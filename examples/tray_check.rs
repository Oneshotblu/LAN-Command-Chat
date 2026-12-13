//! Checks the notification-area behaviour on a sample-data copy (no network, nothing saved):
//! ✕ hides the window but the program keeps running, a click on the icon shows it again, and
//! Quit in the icon's menu really ends it.
//!
//! cargo run --example tray_check

#[cfg(windows)]
fn main() {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("lan_command_chat.exe");
    let mut child = std::process::Command::new(&exe).arg("--demo").env("LANCC_DEMO_TRAY", "1").spawn().expect("start demo");
    let pid = child.id();

    struct Found {
        pid: u32,
        main: HWND,
        tray: HWND,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> i32 {
        unsafe {
            let f = &mut *(lp as *mut Found);
            let mut p = 0u32;
            GetWindowThreadProcessId(hwnd, &mut p);
            if p != f.pid {
                return 1;
            }
            let mut buf = [0u16; 128];
            let n = GetClassNameW(hwnd, buf.as_mut_ptr(), 128) as usize;
            let class = String::from_utf16_lossy(&buf[..n]);
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), 128) as usize;
            let title = String::from_utf16_lossy(&buf[..n]);
            if std::env::var("TRAY_DEBUG").is_ok() {
                println!("  window {hwnd:?} class={class:?} title={title:?} visible={}", IsWindowVisible(hwnd));
            }
            if class == "LANCommandChatTray" {
                f.tray = hwnd;
            } else if title.ends_with("LAN Command Chat") && class != "LANCommandChatTray" {
                f.main = hwnd;
            }
            1
        }
    }
    let find = || {
        let mut f = Found { pid, main: std::ptr::null_mut(), tray: std::ptr::null_mut() };
        unsafe { EnumWindows(Some(each), &mut f as *mut Found as LPARAM) };
        (f.main, f.tray)
    };
    let wait = |what: &str, secs: u64, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            if t.elapsed() > Duration::from_secs(secs) {
                unsafe { std::env::set_var("TRAY_DEBUG", "1") };
                let _ = find();
                let _ = std::process::Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).status();
                panic!("timed out waiting: {what}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("ok: {what} ({} ms)", t.elapsed().as_millis());
    };
    let visible = |h: HWND| unsafe { IsWindowVisible(h) != 0 };

    wait("window and tray icon appear", 30, &|| {
        let (m, t) = find();
        !m.is_null() && !t.is_null() && visible(m)
    });
    let (main, tray) = find();
    std::thread::sleep(Duration::from_millis(800));

    unsafe { PostMessageW(main, WM_CLOSE, 0, 0) };
    wait("✕ hides the window", 10, &|| !visible(main));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(child.try_wait().unwrap().is_none(), "the program must still run");
    println!("ok: still running while hidden");

    unsafe { PostMessageW(tray, WM_APP + 1, 0, WM_LBUTTONUP as LPARAM) };
    wait("a click on the icon shows it again", 10, &|| visible(main));

    unsafe { PostMessageW(main, WM_CLOSE, 0, 0) };
    wait("hidden again", 10, &|| !visible(main));
    unsafe { PostMessageW(tray, WM_COMMAND, 2, 0) }; // Quit
    let t = Instant::now();
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            println!("ok: Quit ends the program ({} ms, {st})", t.elapsed().as_millis());
            break;
        }
        if t.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            panic!("Quit didn't end the program");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("OK");
}

#[cfg(not(windows))]
fn main() {}
