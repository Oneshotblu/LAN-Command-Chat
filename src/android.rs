//! Android integration through JNI (no Java code needed): clipboard, notifications,
//! Wi-Fi binding and multicast lock, runtime permissions, media scanning and a few
//! settings screens. Every function fails soft: it returns `None`/`false` instead
//! of crashing when Android refuses something.

use std::sync::{Mutex, OnceLock};

use jni::objects::{GlobalRef, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};

type JResult<T> = jni::errors::Result<T>;

/// Run `f` with a JNI environment and the app's Activity.
fn with_activity<R>(f: impl FnOnce(&mut JNIEnv, &JObject) -> JResult<R>) -> Option<R> {
    let ctx = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { JObject::from_raw(ctx.context().cast()) };
    let r = env.with_local_frame(64, |env| f(env, &activity));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    std::mem::forget(activity); // owned by Android, never delete it
    r.ok()
}

fn system_service<'a>(env: &mut JNIEnv<'a>, ctx: &JObject, name: &str) -> JResult<JObject<'a>> {
    let n = env.new_string(name)?;
    env.call_method(ctx, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[(&n).into()])?.l()
}

fn jstring_to_string(env: &mut JNIEnv, s: &JObject) -> JResult<String> {
    if s.is_null() {
        return Ok(String::new());
    }
    let js = JString::from(env.new_local_ref(s)?);
    Ok(env.get_string(&js)?.into())
}

/// Android version number (e.g. 34 for Android 14).
pub fn sdk_int() -> i32 {
    with_activity(|env, _| env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()).unwrap_or(26)
}

/// The phone's name as set by the user (falls back to the model name).
pub fn device_name() -> Option<String> {
    with_activity(|env, act| {
        let resolver = env.call_method(act, "getContentResolver", "()Landroid/content/ContentResolver;", &[])?.l()?;
        let key = env.new_string("device_name")?;
        let name = env
            .call_static_method(
                "android/provider/Settings$Global",
                "getString",
                "(Landroid/content/ContentResolver;Ljava/lang/String;)Ljava/lang/String;",
                &[(&resolver).into(), (&key).into()],
            )?
            .l()?;
        let mut s = jstring_to_string(env, &name)?;
        if s.trim().is_empty() {
            let model = env.get_static_field("android/os/Build", "MODEL", "Ljava/lang/String;")?.l()?;
            s = jstring_to_string(env, &model)?;
        }
        Ok(s)
    })
    .filter(|s| !s.trim().is_empty())
}

/// Put text on the Android clipboard.
pub fn copy_text(text: &str) -> bool {
    with_activity(|env, act| {
        let cm = system_service(env, act, "clipboard")?;
        let label = env.new_string(crate::APP_NAME)?;
        let t = env.new_string(text)?;
        let clip = env
            .call_static_method(
                "android/content/ClipData",
                "newPlainText",
                "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                &[(&label).into(), (&t).into()],
            )?
            .l()?;
        env.call_method(&cm, "setPrimaryClip", "(Landroid/content/ClipData;)V", &[(&clip).into()])?;
        Ok(())
    })
    .is_some()
}

/// Text currently on the Android clipboard.
pub fn read_clipboard_text() -> Option<String> {
    with_activity(|env, act| {
        let cm = system_service(env, act, "clipboard")?;
        let clip = env.call_method(&cm, "getPrimaryClip", "()Landroid/content/ClipData;", &[])?.l()?;
        if clip.is_null() {
            return Ok(String::new());
        }
        let count = env.call_method(&clip, "getItemCount", "()I", &[])?.i()?;
        if count < 1 {
            return Ok(String::new());
        }
        let item = env.call_method(&clip, "getItemAt", "(I)Landroid/content/ClipData$Item;", &[JValue::Int(0)])?.l()?;
        let cs = env
            .call_method(&item, "coerceToText", "(Landroid/content/Context;)Ljava/lang/CharSequence;", &[act.into()])?
            .l()?;
        if cs.is_null() {
            return Ok(String::new());
        }
        let s = env.call_method(&cs, "toString", "()Ljava/lang/String;", &[])?.l()?;
        jstring_to_string(env, &s)
    })
    .filter(|s| !s.is_empty())
}

static MULTICAST_LOCK: OnceLock<GlobalRef> = OnceLock::new();

/// Many phones drop broadcast packets unless the app holds a Wi-Fi multicast lock.
pub fn acquire_multicast_lock() -> bool {
    if MULTICAST_LOCK.get().is_some() {
        return true;
    }
    let lock = with_activity(|env, act| {
        let app = env.call_method(act, "getApplicationContext", "()Landroid/content/Context;", &[])?.l()?;
        let wifi = system_service(env, &app, "wifi")?;
        let tag = env.new_string("lan-command-chat")?;
        let lock = env
            .call_method(
                &wifi,
                "createMulticastLock",
                "(Ljava/lang/String;)Landroid/net/wifi/WifiManager$MulticastLock;",
                &[(&tag).into()],
            )?
            .l()?;
        env.call_method(&lock, "setReferenceCounted", "(Z)V", &[JValue::Bool(0)])?;
        env.call_method(&lock, "acquire", "()V", &[])?;
        env.new_global_ref(lock)
    });
    match lock {
        Some(l) => {
            let _ = MULTICAST_LOCK.set(l);
            true
        }
        None => false,
    }
}

static AWAKE_LOCKS: Mutex<Option<(GlobalRef, GlobalRef)>> = Mutex::new(None);

/// Keep the CPU and Wi-Fi running with the screen off: a partial wake lock (released by Android
/// itself after `timeout_ms`, or never when it is 0) and a high-performance Wi-Fi lock.
pub fn hold_awake(timeout_ms: i64) -> bool {
    let mut held = AWAKE_LOCKS.lock().unwrap();
    if held.is_some() {
        return true;
    }
    *held = with_activity(|env, act| {
        let app = env.call_method(act, "getApplicationContext", "()Landroid/content/Context;", &[])?.l()?;
        let tag = env.new_string("lan-command-chat:keep-awake")?;
        let power = system_service(env, &app, "power")?;
        // PowerManager.PARTIAL_WAKE_LOCK = 1
        let wake = env
            .call_method(&power, "newWakeLock", "(ILjava/lang/String;)Landroid/os/PowerManager$WakeLock;", &[JValue::Int(1), (&tag).into()])?
            .l()?;
        env.call_method(&wake, "setReferenceCounted", "(Z)V", &[JValue::Bool(0)])?;
        if timeout_ms > 0 {
            env.call_method(&wake, "acquire", "(J)V", &[JValue::Long(timeout_ms)])?;
        } else {
            env.call_method(&wake, "acquire", "()V", &[])?;
        }
        let wifi = system_service(env, &app, "wifi")?;
        // WifiManager.WIFI_MODE_FULL_HIGH_PERF = 3, WIFI_MODE_FULL_LOW_LATENCY = 4 (Android 10+)
        let mode = if sdk_int() >= 29 { 4 } else { 3 };
        let lock = env
            .call_method(&wifi, "createWifiLock", "(ILjava/lang/String;)Landroid/net/wifi/WifiManager$WifiLock;", &[JValue::Int(mode), (&tag).into()])?
            .l()?;
        env.call_method(&lock, "setReferenceCounted", "(Z)V", &[JValue::Bool(0)])?;
        env.call_method(&lock, "acquire", "()V", &[])?;
        Ok((env.new_global_ref(wake)?, env.new_global_ref(lock)?))
    });
    held.is_some()
}

/// Let go of the locks taken by [`hold_awake`].
pub fn release_awake() {
    let Some((wake, wifi)) = AWAKE_LOCKS.lock().unwrap().take() else { return };
    let _ = with_activity(|env, _| {
        let _ = env.call_method(&wake, "release", "()V", &[]);
        let _ = env.exception_clear(); // already released by its timeout: nothing to do
        env.call_method(&wifi, "release", "()V", &[]).map(|_| ())
    });
}

/// Route all of this app's traffic through Wi-Fi (never mobile data).
/// Returns false when no Wi-Fi network is connected.
pub fn bind_process_to_wifi() -> bool {
    with_activity(|env, act| {
        let cm = system_service(env, act, "connectivity")?;
        let nets = env.call_method(&cm, "getAllNetworks", "()[Landroid/net/Network;", &[])?.l()?;
        let arr = jni::objects::JObjectArray::from(nets);
        let n = env.get_array_length(&arr)?;
        for i in 0..n {
            let net = env.get_object_array_element(&arr, i)?;
            let caps = env
                .call_method(&cm, "getNetworkCapabilities", "(Landroid/net/Network;)Landroid/net/NetworkCapabilities;", &[(&net).into()])?
                .l()?;
            if caps.is_null() {
                continue;
            }
            // NetworkCapabilities.TRANSPORT_WIFI = 1
            let wifi = env.call_method(&caps, "hasTransport", "(I)Z", &[JValue::Int(1)])?.z()?;
            if wifi {
                return env.call_method(&cm, "bindProcessToNetwork", "(Landroid/net/Network;)Z", &[(&net).into()])?.z();
            }
        }
        Ok(false)
    })
    .unwrap_or(false)
}

/// Has the user granted this Android permission?
pub fn has_permission(permission: &str) -> bool {
    with_activity(|env, act| {
        let p = env.new_string(permission)?;
        Ok(env.call_method(act, "checkSelfPermission", "(Ljava/lang/String;)I", &[(&p).into()])?.i()? == 0)
    })
    .unwrap_or(false)
}

/// Show Android's permission prompt for these permissions.
pub fn request_permissions(permissions: &[&str]) -> bool {
    with_activity(|env, act| {
        let arr = env.new_object_array(permissions.len() as i32, "java/lang/String", JObject::null())?;
        for (i, p) in permissions.iter().enumerate() {
            let s = env.new_string(p)?;
            env.set_object_array_element(&arr, i as i32, s)?;
        }
        env.call_method(act, "requestPermissions", "([Ljava/lang/String;I)V", &[(&arr).into(), JValue::Int(7)])?;
        Ok(())
    })
    .is_some()
}

/// The permission needed to read screenshots and photos on this Android version.
pub fn photos_permission() -> &'static str {
    if sdk_int() >= 33 { "android.permission.READ_MEDIA_IMAGES" } else { "android.permission.READ_EXTERNAL_STORAGE" }
}

fn start_intent(action: &str, package_uri: bool) -> bool {
    with_activity(|env, act| {
        let a = env.new_string(action)?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", &[(&a).into()])?;
        if package_uri {
            let pkg = env.call_method(act, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
            let scheme = env.new_string("package")?;
            let uri = env
                .call_static_method(
                    "android/net/Uri",
                    "fromParts",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Landroid/net/Uri;",
                    &[(&scheme).into(), (&pkg).into(), (&JObject::null()).into()],
                )?
                .l()?;
            env.call_method(&intent, "setData", "(Landroid/net/Uri;)Landroid/content/Intent;", &[(&uri).into()])?;
        }
        env.call_method(&intent, "addFlags", "(I)Landroid/content/Intent;", &[JValue::Int(0x1000_0000)])?;
        env.call_method(act, "startActivity", "(Landroid/content/Intent;)V", &[(&intent).into()])?;
        Ok(())
    })
    .is_some()
}

/// Open this app's page in Android Settings (to grant permissions by hand).
pub fn open_app_settings() -> bool {
    start_intent("android.settings.APPLICATION_DETAILS_SETTINGS", true)
}

/// Can the app read and write any file in shared storage (needed to send APKs, EXEs…)?
pub fn has_all_files_access() -> bool {
    if sdk_int() >= 30 {
        with_activity(|env, _| env.call_static_method("android/os/Environment", "isExternalStorageManager", "()Z", &[])?.z())
            .unwrap_or(false)
    } else {
        has_permission("android.permission.READ_EXTERNAL_STORAGE") && has_permission("android.permission.WRITE_EXTERNAL_STORAGE")
    }
}

/// Ask for access to all files (Android opens its own settings screen for it).
pub fn request_all_files_access() -> bool {
    if sdk_int() >= 30 {
        start_intent("android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION", true)
            || start_intent("android.settings.MANAGE_ALL_FILES_ACCESS_PERMISSION", false)
    } else {
        request_permissions(&["android.permission.READ_EXTERNAL_STORAGE", "android.permission.WRITE_EXTERNAL_STORAGE"])
    }
}

/// Open Android's Wi-Fi settings.
pub fn open_wifi_settings() -> bool {
    start_intent("android.settings.WIFI_SETTINGS", false)
}

/// Send the app to the background (the Back button on the main screen).
pub fn move_to_back() {
    let _ = with_activity(|env, act| env.call_method(act, "moveTaskToBack", "(Z)Z", &[JValue::Bool(1)]).map(|_| ()));
}

/// Make a saved picture appear in the Gallery app.
pub fn media_scan(path: &str) {
    let _ = with_activity(|env, act| {
        let arr = env.new_object_array(1, "java/lang/String", JObject::null())?;
        let p = env.new_string(path)?;
        env.set_object_array_element(&arr, 0, p)?;
        env.call_static_method(
            "android/media/MediaScannerConnection",
            "scanFile",
            "(Landroid/content/Context;[Ljava/lang/String;[Ljava/lang/String;Landroid/media/MediaScannerConnection$OnScanCompletedListener;)V",
            &[act.into(), (&arr).into(), (&JObject::null()).into(), (&JObject::null()).into()],
        )?;
        Ok(())
    });
}

/// Post a notification ("Messages" channel). Tapping it opens the app.
pub fn notify(id: i32, title: &str, body: &str) -> bool {
    with_activity(|env, act| {
        let nm = system_service(env, act, "notification")?;
        let channel_id = env.new_string("messages")?;
        if sdk_int() >= 26 {
            let cname = env.new_string("Messages")?;
            // NotificationManager.IMPORTANCE_DEFAULT = 3
            let ch = env.new_object(
                "android/app/NotificationChannel",
                "(Ljava/lang/String;Ljava/lang/CharSequence;I)V",
                &[(&channel_id).into(), (&cname).into(), JValue::Int(3)],
            )?;
            env.call_method(&nm, "createNotificationChannel", "(Landroid/app/NotificationChannel;)V", &[(&ch).into()])?;
        }
        let builder = env.new_object(
            "android/app/Notification$Builder",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[act.into(), (&channel_id).into()],
        )?;
        let icon = env.get_static_field("android/R$drawable", "stat_notify_chat", "I")?.i()?;
        let b = "Landroid/app/Notification$Builder;";
        env.call_method(&builder, "setSmallIcon", format!("(I){b}"), &[JValue::Int(icon)])?;
        let t = env.new_string(title)?;
        env.call_method(&builder, "setContentTitle", format!("(Ljava/lang/CharSequence;){b}"), &[(&t).into()])?;
        let x = env.new_string(body)?;
        env.call_method(&builder, "setContentText", format!("(Ljava/lang/CharSequence;){b}"), &[(&x).into()])?;
        env.call_method(&builder, "setAutoCancel", format!("(Z){b}"), &[JValue::Bool(1)])?;
        // Tap -> open the app.
        let pm = env.call_method(act, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?.l()?;
        let pkg = env.call_method(act, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
        let launch = env
            .call_method(&pm, "getLaunchIntentForPackage", "(Ljava/lang/String;)Landroid/content/Intent;", &[(&pkg).into()])?
            .l()?;
        if !launch.is_null() {
            // FLAG_IMMUTABLE | FLAG_UPDATE_CURRENT
            let pi = env
                .call_static_method(
                    "android/app/PendingIntent",
                    "getActivity",
                    "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;",
                    &[act.into(), JValue::Int(0), (&launch).into(), JValue::Int(0x0400_0000 | 0x0800_0000)],
                )?
                .l()?;
            env.call_method(&builder, "setContentIntent", format!("(Landroid/app/PendingIntent;){b}"), &[(&pi).into()])?;
        }
        let n = env.call_method(&builder, "build", "()Landroid/app/Notification;", &[])?.l()?;
        env.call_method(&nm, "notify", "(ILandroid/app/Notification;)V", &[JValue::Int(id), (&n).into()])?;
        Ok(())
    })
    .is_some()
}

type RectSource = Box<dyn Fn() -> Option<[i32; 4]> + Send + Sync>;
static VISIBLE_RECT: OnceLock<RectSource> = OnceLock::new();

/// Registered by the app's entry point: the part of the window that isn't covered
/// by the status bar, navigation bar or on-screen keyboard (left, top, right, bottom in pixels).
pub fn set_visible_rect_source(f: impl Fn() -> Option<[i32; 4]> + Send + Sync + 'static) {
    let _ = VISIBLE_RECT.set(Box::new(f));
}

/// See [`set_visible_rect_source`].
pub fn visible_rect() -> Option<[i32; 4]> {
    VISIBLE_RECT.get().and_then(|f| f()).filter(|r| r[3] > r[1] && r[2] > r[0])
}

/// Heights in pixels of the status bar (top) and navigation bar (bottom), so the
/// app's content isn't drawn underneath them.
pub fn system_bar_heights() -> (i32, i32) {
    let dimen = |env: &mut JNIEnv, act: &JObject, name: &str| -> JResult<i32> {
        let res = env.call_method(act, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
        let n = env.new_string(name)?;
        let t = env.new_string("dimen")?;
        let p = env.new_string("android")?;
        let id = env
            .call_method(&res, "getIdentifier", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I", &[(&n).into(), (&t).into(), (&p).into()])?
            .i()?;
        if id == 0 {
            return Ok(0);
        }
        env.call_method(&res, "getDimensionPixelSize", "(I)I", &[JValue::Int(id)])?.i()
    };
    with_activity(|env, act| Ok((dimen(env, act, "status_bar_height")?, dimen(env, act, "navigation_bar_height")?)))
        .unwrap_or((72, 48))
}

/// Root of the phone's shared storage (usually `/storage/emulated/0`).
pub fn external_storage() -> String {
    with_activity(|env, _| {
        let f = env.call_static_method("android/os/Environment", "getExternalStorageDirectory", "()Ljava/io/File;", &[])?.l()?;
        let p = env.call_method(&f, "getAbsolutePath", "()Ljava/lang/String;", &[])?.l()?;
        jstring_to_string(env, &p)
    })
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "/storage/emulated/0".to_string())
}
