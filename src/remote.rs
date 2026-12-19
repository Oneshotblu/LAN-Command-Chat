//! Remote screen sharing with mouse and keyboard control.
//!
//! The *viewer* asks to see another PC's screen. The *host* (the PC being shared)
//! either asks the person sitting there to allow it, or lets it in straight away if the
//! viewer gives the host's **master password**. The session runs over the same
//! end-to-end encrypted connection as the chat (see `transport::RemoteChannel`):
//! the host sends the screen (JPEG pieces, or H.264 / PyroWave pictures when both PCs can) and, when
//! the viewer asks, its sound; the viewer sends mouse and keyboard events. While the viewer controls
//! the PC, both clipboards (text and pictures) are kept the same.
//!
//! Session messages (tag byte + JSON + optional data):
//! host → viewer: `A` accepted, `X` denied, `F` changed screen pieces (+ JPEGs), `V` one H.264 picture
//! (hardware video, only when the viewer said it can decode it), `P` one PyroWave picture (GPU wavelet
//! video, same condition), `E` which encoder is in use (or JPEG), `C` control on/off, `W` a warning
//! (why the picture or the input is stuck, or none), `M` 20 ms of the PC's sound (48 kHz stereo 16-bit
//! PCM, sent only after the viewer sent `L`), `N` "no sound from this PC" (its capture failed), `Y` the
//! clipboard changed (text, or a PNG picture), `O` the answer to a ping, `B` bye
//! viewer → host: `I` input, `K` picture received (`F`, `V` and `P`), `Q` quality, `S` which monitor,
//! `J` "send JPEG pictures instead" (the H.264 video couldn't be decoded), `R` the same for PyroWave,
//! `U` "use this codec" (auto, pyrowave, h264 or jpeg: the viewer's choice for this session), `L` sound
//! on/off, `Y` the clipboard changed, `T` ping (the host answers with `O`: that is how the viewer
//! measures the delay), `B` bye
//!
//! Older versions ignore every tag they don't know, and the new ones are only used when both sides
//! said so (`audio` and `clip` in `A`, `clip` in the request; sound only after `L`).
//!
//! "Single app" shows one program of the shared PC in a window of its own (only when both sides say so:
//! `app` in the request, `apps` in `A`, both omitted when false). After the permission the host sends
//! `a` (the windows that can be shared: a JSON list, the PNG icons follow as data) and the viewer answers
//! `h` (share this window of the list; 0 = back to the list). Besides that the viewer may send `g` (send the
//! list again) and `z` (make that window this size). Then the pictures are only the window and the menus and
//! dialogs of its program (the windows it owns, and its popups), and mouse positions (0..1) are positions inside
//! that picture. The sound (`M`) is the program's own when Windows can tell it apart (see `audio`). When the
//! program is closed the host says `B` with `APP_CLOSED`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Cursor};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::audio;
use crate::frames::{self, Rect};
pub use crate::platform::{Monitor, WinInfo, WindowSystem};
use crate::transport::RemoteChannel;
use crate::video::max_parallel;

/// What the viewer asks for (sent as the request text).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteRequest {
    /// Mouse and keyboard control (false = view only).
    pub control: bool,
    /// The host's master password, to connect without asking.
    #[serde(default)]
    pub password: Option<String>,
    /// The 6-digit code from the host's authenticator app (two-step verification).
    #[serde(default)]
    pub code: Option<String>,
    /// Screen stream version the viewer understands (0 = before rev 6).
    #[serde(default)]
    pub v: u32,
    /// Picture formats besides JPEG the viewer can show ("pyrowave", "h264"). Empty = JPEG only (older versions).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codecs: Vec<String>,
    /// The viewer can share its clipboard (text and pictures) while it controls the PC.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clip: bool,
    /// "Single app": the viewer wants one program of this PC, not the screen. A host that doesn't know
    /// it says `apps: false` in `A` and the viewer leaves.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub app: bool,
}

impl RemoteRequest {
    /// Can the viewer decode H.264 video?
    pub fn wants_h264(&self) -> bool {
        self.codecs.iter().any(|c| c == "h264")
    }
    /// Can the viewer decode PyroWave (GPU wavelet video)?
    pub fn wants_pyrowave(&self) -> bool {
        self.codecs.iter().any(|c| c == "pyrowave")
    }
    /// The picture formats this PC can show as a viewer (PyroWave only when a Vulkan device starts
    /// here, H.264 only when a decoder starts here).
    pub fn my_codecs() -> Vec<String> {
        let mut v = Vec::new();
        if crate::pyrowave::available() {
            v.push("pyrowave".to_string());
        }
        if crate::video::can_decode() {
            v.push("h264".to_string());
        }
        v
    }
    pub fn parse(text: &str) -> RemoteRequest {
        serde_json::from_str(text).unwrap_or_default()
    }
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    /// The extra buttons (X1 / X2, "Back" and "Forward"). An older host doesn't know these words and ignores the event.
    Back,
    Forward,
}

/// One input event from the viewer. Mouse positions are 0..1 over the whole shared screen.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum InputEvent {
    Move { x: f32, y: f32 },
    /// A mouse button; Ctrl/Shift held at the press (Ctrl+click, Shift+click).
    Button {
        button: MouseButton,
        down: bool,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
    },
    Wheel { dy: f32, dx: f32 },
    /// A key press (down + up) with modifiers, by Windows virtual-key code.
    Key { vk: u16, ctrl: bool, shift: bool, alt: bool, win: bool },
    /// Typed text.
    Text { text: String },
}

#[derive(Serialize, Deserialize)]
struct Accepted {
    control: bool,
    screen_w: u32,
    screen_h: u32,
    /// The shared PC's monitors (the viewer can pick one, or all).
    #[serde(default)]
    monitors: Vec<Monitor>,
    /// The monitor shown first (-1 = all).
    #[serde(default)]
    screen: i32,
    /// The picture formats besides JPEG this host may send ("pyrowave", "h264"): what the viewer's
    /// codec menu can offer. Absent = an older host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    codecs: Vec<String>,
    /// The host can send its sound (the viewer turns it on with `L`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    audio: bool,
    /// The host shares its clipboard in this session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    clip: bool,
    /// The host can share one program ("Single app").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    apps: bool,
}

#[derive(Serialize, Deserialize)]
struct Screen {
    index: i32,
}

/// Why remote control is stuck on the shared PC right now (None = all fine again).
#[derive(Serialize, Deserialize)]
struct Warning {
    text: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Reason {
    reason: String,
}

/// One picture message: the screen size and the changed pieces (JPEG data follows, in order).
#[derive(Serialize, Deserialize)]
struct FrameHead {
    seq: u64,
    w: u32,
    h: u32,
    /// None = one whole JPEG (versions before rev 6).
    #[serde(default)]
    rects: Option<Vec<Patch>>,
}

/// One H.264 picture (Annex-B data follows; `key` = a whole picture the decoder can start from) or one
/// PyroWave picture (always whole).
#[derive(Serialize, Deserialize)]
struct VideoHead {
    seq: u64,
    w: u32,
    h: u32,
    key: bool,
}

/// How the pictures are sent now: H.264 with this encoder, PyroWave, or JPEG (both false).
#[derive(Serialize, Deserialize, Default)]
struct CodecInfo {
    h264: bool,
    #[serde(default)]
    pyrowave: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    hardware: bool,
}

/// The codec the viewer wants for this session (`CodecChoice::key`).
#[derive(Serialize, Deserialize)]
struct CodecPick {
    codec: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Patch {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    len: u32,
}

#[derive(Serialize, Deserialize)]
struct Seq {
    seq: u64,
}

#[derive(Serialize, Deserialize)]
struct Control {
    control: bool,
}

/// The picture quality the viewer wants: `level` 0 fast, 1 balanced, 2 sharp. `saver` = "Data saver"
/// (sent with level 1, so a host that doesn't know it uses Balanced). `fps` is the viewer's frame-rate
/// limit (0 = not said).
#[derive(Serialize, Deserialize)]
struct Quality {
    level: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    saver: bool,
    #[serde(default)]
    fps: u32,
}

/// A ping and its answer: `n` is the viewer's own clock in ms, sent back as it came.
#[derive(Serialize, Deserialize)]
struct Ping {
    n: u64,
}

/// The viewer wants the host's sound (or not any more).
#[derive(Serialize, Deserialize)]
struct Listen {
    on: bool,
}

/// What a packet of sound holds (the PCM data follows). Only 48 kHz stereo is understood.
#[derive(Serialize, Deserialize)]
struct AudioHead {
    rate: u32,
    ch: u16,
}

/// The host says whether it can send its sound (false: the capture failed).
#[derive(Serialize, Deserialize)]
struct AudioState {
    audio: bool,
}

/// What a clipboard message holds: "text" (UTF-8) or "png".
#[derive(Serialize, Deserialize)]
struct ClipHead {
    kind: String,
}

/// One window the viewer may share ("Single app"). Its PNG icon, `icon_len` bytes (0 = none), is in the
/// data of the message, in the order of the list.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AppItem {
    /// The window (an HWND): what the viewer sends back to choose it.
    pub hwnd: u64,
    pub pid: u32,
    pub title: String,
    /// The program's file name (notepad.exe).
    pub exe: String,
    pub w: u32,
    pub h: u32,
    #[serde(default)]
    pub min: bool,
    #[serde(default)]
    pub icon_len: u32,
}

#[derive(Serialize, Deserialize)]
struct AppList {
    apps: Vec<AppItem>,
}

/// The viewer shares this window of the last list (0 = back to the list).
#[derive(Serialize, Deserialize)]
struct AppPick {
    hwnd: u64,
}

/// The viewer wants the shared window this big (pixels).
#[derive(Serialize, Deserialize)]
struct AppSize {
    w: u32,
    h: u32,
}

/// What the host says when the shared program is gone.
pub const APP_CLOSED: &str = "The app was closed.";
/// What the viewer says when the host can't share one program.
pub const APP_NEEDS_UPDATE: &str = "Update LAN Command Chat on that PC to use this.";
/// The most windows listed, and the biggest icon (PNG bytes) taken for one.
const APP_LIST_MAX: usize = 200;
const APP_ICON_MAX: usize = 8 * 1024;
/// A window of the same program this close to the shared one (pixels) is part of it: menus, tooltips, dialogs.
const ZONE_REACH: i32 = 8;
/// A resize is applied when the viewer hasn't asked for another for this long (dragging an edge asks all the time).
const RESIZE_AFTER: Duration = Duration::from_millis(300);
/// The smallest side a viewer can make the shared window.
const MIN_SIDE: u32 = 120;
/// Windows that belong to Windows' own desktop, never offered.
const SHELL_CLASSES: [&str; 4] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];
/// Menus and tooltips (also popups by style, which is what the real window list says).
const POPUP_CLASSES: [&str; 2] = ["#32768", "tooltips_class32"];
/// How many owners up a window is followed to find the shared one.
const OWNER_DEPTH: usize = 8;

/// A part of the desktop in pixels: (x, y, width, height).
pub type Area = (i32, i32, i32, i32);

/// The windows to offer in the list: on screen, a program's own window (no owner, not a tool window, with a
/// title), not this program (its main window, the red bar, the app windows) and not Windows' desktop.
pub fn app_candidates(all: &[WinInfo], own_pid: u32) -> Vec<&WinInfo> {
    all.iter()
        .filter(|w| {
            w.shown
                && w.owner == 0
                && !w.tool
                && w.pid != own_pid
                && w.pid != 0
                && !w.title.trim().is_empty()
                && w.rect.2 > 0
                && w.rect.3 > 0
                && !SHELL_CLASSES.contains(&w.class.as_str())
        })
        .take(APP_LIST_MAX)
        .collect()
}

/// The windows that belong to the shared one `hwnd` (of program `pid`): those on screen that it owns (a dialog, or a
/// dialog of a dialog: the `GetWindow(GW_OWNER)` chain) and the popups, menus and tooltips of that program. A second
/// main window of the same program (a second Chrome window) is not part of it.
pub fn zone_windows(all: &[WinInfo], hwnd: u64, pid: u32) -> Vec<Area> {
    fn owned<'a>(all: &'a [WinInfo], mut w: &'a WinInfo, hwnd: u64) -> bool {
        for _ in 0..OWNER_DEPTH {
            if w.owner == hwnd {
                return true;
            }
            match all.iter().find(|o| o.hwnd == w.owner) {
                Some(o) if w.owner != 0 => w = o,
                _ => return false,
            }
        }
        false
    }
    all.iter()
        .filter(|w| w.pid == pid && w.hwnd != hwnd && w.shown && !w.minimized)
        .filter(|w| owned(all, w, hwnd) || w.popup || POPUP_CLASSES.iter().any(|c| w.class.starts_with(c)))
        .map(|w| w.rect)
        .collect()
}

/// What is sent for a shared window: its rectangle joined with those of `same_program` (`zone_windows`: menus, dialogs,
/// tooltips) that touch it, kept inside the `desktop`, with even sides (video wants that).
/// None when nothing of it is on the desktop.
pub fn app_zone(main: Area, same_program: &[Area], desktop: Area) -> Option<Area> {
    let edges = |a: Area| (a.0, a.1, a.0 + a.2, a.1 + a.3);
    let (ml, mt, mr, mb) = edges(main);
    let (mut l, mut t, mut r, mut b) = (ml, mt, mr, mb);
    for o in same_program.iter().filter(|o| o.2 > 0 && o.3 > 0) {
        let (ol, ot, o_r, ob) = edges(*o);
        if ol < mr + ZONE_REACH && o_r > ml - ZONE_REACH && ot < mb + ZONE_REACH && ob > mt - ZONE_REACH {
            (l, t, r, b) = (l.min(ol), t.min(ot), r.max(o_r), b.max(ob));
        }
    }
    let (dl, dt, dr, db) = edges(desktop);
    let (l, t, r, b) = (l.max(dl), t.max(dt), r.min(dr), b.min(db));
    let (w, h) = ((r - l).max(0) & !1, (b - t).max(0) & !1);
    (w >= 2 && h >= 2).then_some((l, t, w, h))
}

/// The size a viewer's "make that window this big" can ask for: not tiny, not bigger than the desktop.
pub fn resize_target(w: u32, h: u32, desktop: Area) -> (u32, u32) {
    let most = |d: i32| if d > 0 { (d as u32).max(MIN_SIDE) } else { 16_384 };
    (w.clamp(MIN_SIDE, most(desktop.2)), h.clamp(MIN_SIDE, most(desktop.3)))
}

/// The list of windows as the viewer reads it: each with its icon. None when the message doesn't add up.
fn parse_apps(json: &[u8], data: &[u8]) -> Option<Vec<(AppItem, Option<Vec<u8>>)>> {
    let list: AppList = serde_json::from_slice(json).ok()?;
    let mut at = 0usize;
    let mut out = Vec::new();
    for mut item in list.apps.into_iter().take(APP_LIST_MAX) {
        let len = item.icon_len as usize;
        let icon = match len {
            0 => None,
            1..=APP_ICON_MAX if at + len <= data.len() => Some(data[at..at + len].to_vec()),
            _ => return None,
        };
        at += len;
        item.title = item.title.chars().take(200).collect();
        out.push((item, icon));
    }
    Some(out)
}

// ------------------------------------------------------------ master password

const PW_ROUNDS: u32 = 100_000;

fn stretch(salt: &[u8], password: &str) -> [u8; 32] {
    let mut h: [u8; 32] = Sha256::new().chain_update(salt).chain_update(password.as_bytes()).finalize().into();
    for _ in 0..PW_ROUNDS {
        h = Sha256::new().chain_update(salt).chain_update(h).finalize().into();
    }
    h
}

/// Store a master password as `salt$hash` (salted, stretched SHA-256).
pub fn hash_password(password: &str) -> String {
    let salt = uuid::Uuid::new_v4();
    format!("{}${}", crate::crypto::to_hex(salt.as_bytes()), crate::crypto::to_hex(&stretch(salt.as_bytes(), password)))
}

/// Check a password against a stored `salt$hash`.
pub fn verify_password(password: &str, stored: &str) -> bool {
    let Some((salt, hash)) = stored.split_once('$') else { return false };
    let (Some(salt), Some(hash)) = (crate::crypto::from_hex(salt), crate::crypto::from_hex(hash)) else { return false };
    let got = stretch(&salt, password);
    // Constant-time comparison.
    hash.len() == 32 && got.iter().zip(hash.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// What the host does with a request.
#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    /// No password given: the person at this PC decides.
    Ask,
    /// Password (and authenticator code, when two-step is on) are right. `totp_step` is the
    /// authenticator step that was used: remember it, a code works only once.
    Allow { totp_step: Option<u64> },
    /// Refuse with `reason`. `wrong` is set when a wrong password or code should count against the device.
    Refuse { reason: &'static str, wrong: Option<&'static str> },
}

/// Decide a request that may carry the master password: `locked` = this device is paused after
/// too many wrong tries; `stored_hash` = the master password as stored (empty = none);
/// `totp_b32` = the authenticator secret (empty = two-step off); `now` = unix seconds.
pub fn admit(req: &RemoteRequest, locked: bool, stored_hash: &str, totp_b32: &str, now: u64, totp_last: Option<u64>) -> Admission {
    let Some(pw) = req.password.as_deref().filter(|p| !p.is_empty()) else { return Admission::Ask };
    if locked {
        return Admission::Refuse { reason: "Too many wrong passwords. Wait a few minutes and try again.", wrong: None };
    }
    if stored_hash.is_empty() {
        return Admission::Refuse {
            reason: "No master password is set on that computer. Connect without it and ask the person there to allow it.",
            wrong: None,
        };
    }
    if !verify_password(pw, stored_hash) {
        return Admission::Refuse { reason: "Wrong master password.", wrong: Some("a wrong master password") };
    }
    let mut totp_step = None;
    if let Some(secret) = crate::totp::base32_decode(totp_b32).filter(|s| !s.is_empty()) {
        let code = req.code.as_deref().unwrap_or_default();
        if code.trim().is_empty() {
            return Admission::Refuse {
                reason: "That computer uses two-step verification: also enter the 6-digit code from its authenticator app.",
                wrong: None,
            };
        }
        match crate::totp::verify(&secret, code, now, totp_last) {
            Some(step) => totp_step = Some(step),
            None => {
                return Admission::Refuse {
                    reason: "Wrong or expired authenticator code. Wait for the next code and try again.",
                    wrong: Some("a wrong authenticator code"),
                };
            }
        }
    }
    Admission::Allow { totp_step }
}

// ------------------------------------------------------------ shared clipboard

/// The biggest clipboard text (bytes) and picture (as PNG, bytes) that are shared.
const CLIP_MAX_TEXT: usize = 1 << 20;
const CLIP_MAX_IMAGE: usize = 16 << 20;
/// The biggest picture once unpacked (pixels): a small PNG can't make the receiver allocate gigabytes.
const CLIP_MAX_PIXELS: u64 = 25_000_000;
/// How often each side looks at its clipboard.
const CLIP_EVERY: Duration = Duration::from_millis(500);

/// What a clipboard holds: text or a picture (RGBA).
#[derive(Clone, PartialEq, Hash, Debug)]
pub enum Clip {
    Text(String),
    Image { w: u32, h: u32, rgba: Vec<u8> },
}

/// A clipboard this PC can read and write: the system one, or a fake in the tests.
pub trait Clipboard: Send {
    /// What is on it now (None = empty, or something that isn't shared).
    fn get(&mut self) -> Option<Clip>;
    fn set(&mut self, clip: Clip);
    /// Can it have changed since `get` last read it? False = certainly not, so nobody reads (and compares) a
    /// big picture twice a second for nothing. The default can't tell.
    fn changed(&mut self) -> bool {
        true
    }
}

/// Opens a clipboard (None when there is none to open).
pub type ClipboardMaker = Arc<dyn Fn() -> Option<Box<dyn Clipboard>> + Send + Sync>;

/// The system clipboard: text and pictures on Windows, only text on Android.
pub fn system_clipboard() -> ClipboardMaker {
    Arc::new(|| system_clip::open().map(|c| Box::new(c) as Box<dyn Clipboard>))
}

#[cfg(not(target_os = "android"))]
mod system_clip {
    use super::{Clip, Clipboard};

    /// The clipboard and the sequence number it had when `get` last read it.
    pub struct System(arboard::Clipboard, u32);

    pub fn open() -> Option<System> {
        arboard::Clipboard::new().ok().map(|c| System(c, 0))
    }

    /// Windows counts every change of the clipboard (0 = can't tell, e.g. no access to it).
    fn sequence() -> u32 {
        #[cfg(windows)]
        // SAFETY: plain call, no arguments.
        return unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        #[cfg(not(windows))]
        0
    }

    impl Clipboard for System {
        fn get(&mut self) -> Option<Clip> {
            let seq = sequence();
            let text = self.0.get_text();
            let image = if matches!(&text, Ok(t) if !t.is_empty()) { None } else { Some(self.0.get_image()) };
            // (Someone else holding the clipboard just now: it is looked at again next time.)
            if !matches!(text, Err(arboard::Error::ClipboardOccupied)) && !matches!(image, Some(Err(arboard::Error::ClipboardOccupied))) {
                self.1 = seq;
            }
            match image {
                None => text.ok().map(Clip::Text),
                Some(img) => {
                    let img = img.ok()?;
                    Some(Clip::Image { w: img.width as u32, h: img.height as u32, rgba: img.bytes.into_owned() })
                }
            }
        }

        fn set(&mut self, clip: Clip) {
            let _ = match clip {
                Clip::Text(text) => self.0.set_text(text),
                Clip::Image { w, h, rgba } => self.0.set_image(arboard::ImageData { width: w as usize, height: h as usize, bytes: rgba.into() }),
            };
        }

        fn changed(&mut self) -> bool {
            let now = sequence();
            now == 0 || now != self.1
        }
    }
}

#[cfg(target_os = "android")]
mod system_clip {
    use super::{Clip, Clipboard};

    pub struct System;

    pub fn open() -> Option<System> {
        Some(System)
    }

    // shortcut: text only, pictures aren't read or written on Android; upgrade when the phone needs them.
    impl Clipboard for System {
        fn get(&mut self) -> Option<Clip> {
            crate::android::read_clipboard_text().filter(|t| !t.is_empty()).map(Clip::Text)
        }

        fn set(&mut self, clip: Clip) {
            if let Clip::Text(text) = clip {
                crate::android::copy_text(&text);
            }
        }
    }
}

impl Clip {
    fn fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.hash(&mut h);
        h.finish()
    }

    /// The message for this content: its kind and data. None when it is too big (or can't be packed).
    fn encode(&self) -> Option<(&'static str, Vec<u8>)> {
        match self {
            Clip::Text(t) => (!t.is_empty() && t.len() <= CLIP_MAX_TEXT).then(|| ("text", t.clone().into_bytes())),
            Clip::Image { w, h, rgba } => {
                use image::{ExtendedColorType, ImageEncoder, codecs::png};
                let mut bytes = Vec::new();
                png::PngEncoder::new_with_quality(&mut bytes, png::CompressionType::Fast, png::FilterType::Sub)
                    .write_image(rgba, *w, *h, ExtendedColorType::Rgba8)
                    .ok()?;
                (bytes.len() <= CLIP_MAX_IMAGE).then_some(("png", bytes))
            }
        }
    }

    /// The content of a message from the other PC; None unless it is valid and within the limits.
    fn decode(kind: &str, data: &[u8]) -> Option<Clip> {
        match kind {
            "text" if !data.is_empty() && data.len() <= CLIP_MAX_TEXT => Some(Clip::Text(std::str::from_utf8(data).ok()?.to_string())),
            "png" if data.len() <= CLIP_MAX_IMAGE => {
                let (w, h) = image::ImageReader::with_format(Cursor::new(data), image::ImageFormat::Png).into_dimensions().ok()?;
                if w == 0 || h == 0 || u64::from(w) * u64::from(h) > CLIP_MAX_PIXELS {
                    return None;
                }
                let rgba = image::load_from_memory_with_format(data, image::ImageFormat::Png).ok()?.into_rgba8().into_raw();
                Some(Clip::Image { w, h, rgba })
            }
            _ => None,
        }
    }
}

/// Keeps this PC's clipboard and the other PC's the same over the session channel.
struct ClipSync {
    ch: RemoteChannel,
    /// The clipboard, and the fingerprint of what was last sent or received: a copy that just
    /// arrived is not sent back, and what was on the clipboard before the session is not sent at all.
    inner: std::sync::Mutex<(Box<dyn Clipboard>, u64)>,
}

impl ClipSync {
    fn new(ch: RemoteChannel, mut cb: Box<dyn Clipboard>) -> Arc<ClipSync> {
        let last = cb.get().map_or(0, |c| c.fingerprint());
        Arc::new(ClipSync { ch, inner: std::sync::Mutex::new((cb, last)) })
    }

    /// Look at the clipboard; a change is sent when `send`, else only noted (it is nobody's business).
    fn poll(&self, send: bool) -> io::Result<()> {
        let msg = {
            let mut g = self.inner.lock().unwrap();
            if !g.0.changed() {
                return Ok(());
            }
            let Some(clip) = g.0.get() else { return Ok(()) };
            let now = clip.fingerprint();
            if now == g.1 {
                return Ok(());
            }
            g.1 = now;
            if send { clip.encode() } else { None }
        };
        match msg {
            Some((kind, data)) => self.ch.send_msg(b'Y', &serde_json::to_vec(&ClipHead { kind: kind.into() }).unwrap(), &data),
            None => Ok(()),
        }
    }

    /// Put what the other PC copied on this clipboard.
    fn receive(&self, json: &[u8], data: &[u8]) {
        let Ok(head) = serde_json::from_slice::<ClipHead>(json) else { return };
        let Some(clip) = Clip::decode(&head.kind, data) else { return };
        let mut g = self.inner.lock().unwrap();
        g.0.set(clip);
        // What the clipboard holds now (it may differ a little from what was set, e.g. line ends).
        g.1 = g.0.get().map_or(0, |c| c.fingerprint());
    }
}

/// Look at the clipboard twice a second until `done`; `share` says whether a change may be sent.
fn watch_clipboard(link: Arc<ClipSync>, share: impl Fn() -> bool + Send + 'static, done: impl Fn() -> bool + Send + 'static) {
    std::thread::spawn(move || {
        while !done() {
            if link.poll(share()).is_err() {
                break;
            }
            // In short steps, so the end of the session is noticed at once.
            let t = Instant::now();
            while t.elapsed() < CLIP_EVERY && !done() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    });
}

// ------------------------------------------------------------------- host

/// How often the viewer pings the host.
const PING_EVERY: Duration = Duration::from_secs(2);

/// How long the viewer waits before each try to reconnect after a dropped connection (then it gives up).
pub const RECONNECT_WAITS: [Duration; 5] =
    [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8), Duration::from_secs(8)];

/// Version of the screen stream: 2 = only the changed parts of the screen are sent (rev 6).
pub const STREAM_VERSION: u32 = 2;

/// Widest picture sent: every preset sends the monitor's own resolution (nothing is shrunk on the
/// processor for each picture), except above 4K.
pub const MAX_WIDTH: u32 = 3840;

/// The "Data saver" preset (the levels before it are 0 fast, 1 balanced, 2 sharp).
pub const DATA_SAVER: u8 = 3;

/// Quality presets: (largest width, highest frames per second, JPEG quality). The first three differ
/// only in compression; Data saver also sends 30 fps and nothing wider than 1920 pixels.
pub fn quality_preset(level: u8) -> (u32, u32, u8) {
    match level {
        0 => (MAX_WIDTH, 60, 60), // fast
        2 => (MAX_WIDTH, 60, 85), // sharp
        DATA_SAVER => (1920, 30, 50), // Data saver
        _ => (MAX_WIDTH, 60, 72), // balanced
    }
}

/// Video bit rate in kbit/s for a quality level.
pub fn video_kbps(level: u8) -> u32 {
    match level {
        0 => 8_000,
        2 => 25_000,
        DATA_SAVER => 3_000,
        _ => 15_000,
    }
}

/// The quality level a `Q` message asks for (Data saver only when it says so; level 1 is what an older host reads).
fn level_of(q: &Quality) -> u8 {
    if q.saver { DATA_SAVER } else { q.level.min(2) }
}

/// The lowest H.264 bit rate (kbit/s) and JPEG quality the adaptive rate goes down to.
const ADAPT_MIN_KBPS: u32 = 1_500;
const ADAPT_MIN_JPEG: u32 = 30;
/// The rate changes at most once a second, by about 15 % a step; it climbs back after this long without a queue.
const ADAPT_EVERY: Duration = Duration::from_secs(1);
const ADAPT_CALM: Duration = Duration::from_secs(4);
/// A running H.264 encoder that can't change its rate is replaced at most this often (and only for a big gap).
const REBUILD_EVERY: Duration = Duration::from_secs(5);

/// A picture the network takes longer than this to accept is a slow one. One slow picture says nothing (a big key
/// picture alone takes that long on a slow Wi-Fi); `SLOW_RUN` in a row mean the link can't carry the rate.
const SLOW_SEND: Duration = Duration::from_millis(60);
const SLOW_RUN: u32 = 3;

/// Is the queue towards the viewer building up? `waited` = how long the host had to wait for the viewer
/// to acknowledge earlier pictures, `slow_sends` = how many of the last pictures in a row the network was slow to take.
pub fn is_congested(waited: Duration, slow_sends: u32) -> bool {
    waited > Duration::from_millis(100) || slow_sends >= SLOW_RUN
}

/// One step of the adaptive rate (kbit/s, or JPEG quality: any unit that has a `target` and a `floor`).
/// Pure: while the queue builds up the rate drops ~15 % (not below `floor`); after `calm` without a
/// queue it climbs ~15 % back towards `target`; never more than one change per `ADAPT_EVERY` (`since_change`).
pub fn adapt_rate(cur: u32, target: u32, floor: u32, congested: bool, calm: Duration, since_change: Duration) -> u32 {
    let floor = floor.min(target);
    let cur = cur.clamp(floor, target);
    if since_change < ADAPT_EVERY {
        cur
    } else if congested {
        (cur * 85 / 100).max(floor)
    } else if calm >= ADAPT_CALM {
        (cur * 115 / 100).max(cur + 1).min(target)
    } else {
        cur
    }
}

/// Bytes one PyroWave picture may use for a picture of `w` x `h`. PyroWave fills its budget
/// whatever is on the screen, so this sets both the quality and the network use: about 0.05 / 0.1 /
/// 0.2 bytes per pixel (at 1920x1080: 104 / 207 / 415 KB; about 36 / 40 / 41 dB on a text screen).
pub fn pyro_budget(level: u8, w: u32, h: u32) -> usize {
    let per_pixel = match level {
        0 => 0.05,
        2 => 0.20,
        _ => 0.10,
    };
    ((w as f64 * h as f64 * per_pixel) as usize).max(24_000)
}

/// How the pictures are sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Codec {
    #[default]
    Jpeg,
    H264,
    PyroWave,
}

/// The codec the viewer wants for a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodecChoice {
    /// The host's preference: PyroWave when both PCs can, else H.264, else JPEG.
    #[default]
    Auto,
    PyroWave,
    H264,
    Jpeg,
}

impl CodecChoice {
    pub fn key(self) -> &'static str {
        match self {
            CodecChoice::Auto => "auto",
            CodecChoice::PyroWave => "pyrowave",
            CodecChoice::H264 => "h264",
            CodecChoice::Jpeg => "jpeg",
        }
    }
    /// Unknown words mean Auto (a newer viewer may know more codecs).
    pub fn from_key(key: &str) -> CodecChoice {
        match key {
            "pyrowave" => CodecChoice::PyroWave,
            "h264" => CodecChoice::H264,
            "jpeg" => CodecChoice::Jpeg,
            _ => CodecChoice::Auto,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            CodecChoice::Auto => "Auto",
            CodecChoice::PyroWave => "PyroWave",
            CodecChoice::H264 => "H.264",
            CodecChoice::Jpeg => "JPEG",
        }
    }
    fn from_u8(n: u8) -> CodecChoice {
        [CodecChoice::Auto, CodecChoice::PyroWave, CodecChoice::H264, CodecChoice::Jpeg].get(n as usize).copied().unwrap_or_default()
    }
}

/// What to send the pictures with: the viewer's choice when this host can do it, else the host's
/// own preference (PyroWave, then H.264, then JPEG).
pub fn choose_codec(choice: CodecChoice, pyrowave: bool, h264: bool) -> Codec {
    match choice {
        CodecChoice::Jpeg => Codec::Jpeg,
        CodecChoice::PyroWave if pyrowave => Codec::PyroWave,
        CodecChoice::H264 if h264 => Codec::H264,
        _ if pyrowave => Codec::PyroWave,
        _ if h264 => Codec::H264,
        _ => Codec::Jpeg,
    }
}

/// A short name for an H.264 encoder, for the toolbar: "NVENC", "Quick Sync", "AMF", else
/// "hardware" or "software".
pub fn short_encoder(name: &str, hardware: bool) -> String {
    let n = name.to_lowercase();
    let short = if n.contains("nvidia") {
        "NVENC"
    } else if n.contains("intel") || n.contains("quick sync") {
        "Quick Sync"
    } else if n.contains("amd") || n.contains("radeon") {
        "AMF"
    } else if hardware {
        "hardware"
    } else {
        "software"
    };
    short.to_string()
}

/// The running H.264 encoder, what it was made for, the bit rate it runs at now and when it was started.
struct VideoOut {
    enc: crate::video::H264Encoder,
    size: (u32, u32),
    level: u8,
    fps: u32,
    kbps: u32,
    since: Instant,
}

/// The running PyroWave encoder and what it was made for.
struct PyroOut {
    enc: crate::pyrowave::PyroEncoder,
    size: (u32, u32),
    level: u8,
}

/// The encoder in use (none = JPEG pictures) and what the viewer was last told.
#[derive(Default)]
struct Encoders {
    pyro: Option<PyroOut>,
    video: Option<VideoOut>,
    told: Codec,
    /// The next H.264 picture must be one the decoder can start from.
    need_key: bool,
}

impl Encoders {
    fn codec(&self) -> Codec {
        if self.pyro.is_some() {
            Codec::PyroWave
        } else if self.video.is_some() {
            Codec::H264
        } else {
            Codec::Jpeg
        }
    }

    /// Make the encoder match what is wanted for pictures of `size` (even sides), the quality
    /// `level` and the H.264 bit rate `kbps` (the adaptive one): start one, switch codec, or fall back
    /// to JPEG when a codec doesn't start. Tells the viewer when the codec changed. True = a new
    /// encoder or codec: a whole picture must follow.
    fn update(&mut self, ctl: &HostControl, ch: &RemoteChannel, size: (u32, u32), fps: u32, level: u8, kbps: u32) -> bool {
        let usable = size.0 >= 16 && size.1 >= 16;
        let mut started = false;
        // Each failure switches that codec off, so this ends after at most three rounds.
        loop {
            // (PyroWave fills its budget whatever the screen shows: not in Data saver.)
            let pyro_ok = ctl.pyrowave.load(Ordering::Relaxed) && level != DATA_SAVER;
            let want = if usable {
                choose_codec(ctl.choice(), pyro_ok, ctl.video.load(Ordering::Relaxed))
            } else {
                Codec::Jpeg
            };
            match want {
                Codec::PyroWave => {
                    if self.pyro.as_ref().is_some_and(|p| p.size == size && p.level == level) {
                        break;
                    }
                    self.video = None;
                    match crate::pyrowave::PyroEncoder::new(size.0, size.1, pyro_budget(level, size.0, size.1)) {
                        Ok(enc) => {
                            self.pyro = Some(PyroOut { enc, size, level });
                            started = true;
                            break;
                        }
                        Err(_) => {
                            self.pyro = None;
                            ctl.pyrowave.store(false, Ordering::Relaxed);
                        }
                    }
                }
                Codec::H264 => {
                    if let Some(v) = self.video.as_mut().filter(|v| v.size == size && v.level == level && v.fps == fps) {
                        if v.kbps == kbps {
                            break;
                        }
                        if v.enc.set_bitrate(kbps) {
                            v.kbps = kbps;
                            break;
                        }
                        // It can't change its rate while running: a new one only for a big gap, and not too often.
                        if v.kbps.abs_diff(kbps) * 10 <= v.kbps * 3 || v.since.elapsed() < REBUILD_EVERY {
                            break;
                        }
                    }
                    self.pyro = None;
                    match crate::video::H264Encoder::new(size.0, size.1, fps, kbps) {
                        Ok(enc) => {
                            self.video = Some(VideoOut { enc, size, level, fps, kbps, since: Instant::now() });
                            self.need_key = true;
                            started = true;
                            break;
                        }
                        Err(_) => {
                            self.video = None;
                            ctl.video.store(false, Ordering::Relaxed);
                        }
                    }
                }
                Codec::Jpeg => {
                    self.pyro = None;
                    self.video = None;
                    break;
                }
            }
        }
        let now = self.codec();
        if started || now != self.told {
            let info = match (&self.pyro, &self.video) {
                (Some(p), _) => CodecInfo { pyrowave: true, name: p.enc.name().to_string(), hardware: true, ..Default::default() },
                (_, Some(v)) => CodecInfo { h264: true, name: v.enc.name().to_string(), hardware: v.enc.is_hardware(), ..Default::default() },
                _ => CodecInfo::default(),
            };
            let _ = ch.send_msg(b'E', &serde_json::to_vec(&info).unwrap(), &[]);
            self.told = now;
            started = true;
        }
        started
    }

    /// Encode one whole picture with the codec in use: (codec, key picture, data). None = JPEG.
    fn encode(&mut self, bgra: &[u8]) -> Option<(Codec, bool, Result<Vec<u8>, String>)> {
        if let Some(p) = self.pyro.as_mut() {
            return Some((Codec::PyroWave, true, p.enc.encode(bgra)));
        }
        let v = self.video.as_mut()?;
        let key = std::mem::take(&mut self.need_key);
        Some((Codec::H264, key, v.enc.encode(bgra, key)))
    }
}

/// Screen tiles compared between frames (pixels).
const TILE: u32 = 64;
/// Tall regions are cut into bands of this many rows, compressed side by side on all cores.
const BAND: u32 = 128;
/// Pictures sent but not yet acknowledged by the viewer, at most.
const IN_FLIGHT: u64 = 2;
/// Above this share of the screen changed, one full picture is sent instead of pieces.
const FULL_ABOVE: f32 = 0.6;

/// Live switches for a running host session.
#[derive(Clone)]
pub struct HostControl {
    /// Accept mouse and keyboard from the viewer.
    pub control: Arc<AtomicBool>,
    /// End the session.
    pub stop: Arc<AtomicBool>,
    quality: Arc<AtomicU8>,
    /// The viewer's frame-rate limit (the preset's own limit applies too).
    fps_cap: Arc<AtomicU8>,
    /// Monitor being shown (index in `monitors`, -1 = all of them).
    screen: Arc<AtomicI32>,
    /// The whole desktop (x, y, width, height) and its monitors, the main one first.
    desktop: (i32, i32, i32, i32),
    monitors: Arc<Vec<Monitor>>,
    /// A window running as administrator is in front (Windows then drops the mouse and keyboard a
    /// normal program sends); updated by [`run_host`] every 0.7 s.
    pub admin_in_front: Arc<AtomicBool>,
    /// Send the pictures as H.264 video. Set only when the viewer can decode it and the person
    /// allows it; it goes back to false if the video fails or the viewer asks for JPEG.
    pub video: Arc<AtomicBool>,
    /// Send the pictures as PyroWave (GPU wavelet video): set only when the viewer can decode it and
    /// the person allows it; it goes back to false if PyroWave fails or the viewer can't decode it.
    pub pyrowave: Arc<AtomicBool>,
    /// The viewer's choice of codec (a `CodecChoice` as a number).
    prefer: Arc<AtomicU8>,
    /// The viewer wants this PC's sound.
    listen: Arc<AtomicBool>,
    /// Where the sound comes from (None = this host sends none).
    pub audio: Option<audio::Source>,
    /// Opens the clipboard to share with the viewer (None = not shared).
    pub clipboard: Option<ClipboardMaker>,
    /// The windows of this PC (None = this host can't share one program).
    pub apps: Option<Arc<dyn WindowSystem>>,
    /// This session shares one program ("Single app"), not the screen. Set before the session starts.
    pub single_app: bool,
    app: Arc<std::sync::Mutex<AppShare>>,
}

/// What the host keeps about a "Single app" session.
#[derive(Default)]
struct AppShare {
    /// The windows of the last list sent: only these can be chosen.
    listed: Vec<u64>,
    /// The chosen window and its program's process id (None = the viewer is still choosing).
    chosen: Option<(u64, u32)>,
    /// What the chosen program is called (for the red bar).
    name: String,
    /// The part of the desktop being shared, found again before every picture (None = nothing to share now).
    zone: Option<Area>,
    /// The list has to be sent: when the viewer is let in, and when it asks again.
    send_list: bool,
    /// A resize the viewer asked for, and when it asked.
    resize: Option<(u32, u32, Instant)>,
}

impl HostControl {
    /// Without monitor information (everything is shared as one picture).
    pub fn new(control: bool) -> HostControl {
        Self::with_monitors(control, (0, 0, 0, 0), Vec::new())
    }

    /// With this PC's desktop and monitors: the main monitor is shown first.
    pub fn with_monitors(control: bool, desktop: (i32, i32, i32, i32), monitors: Vec<Monitor>) -> HostControl {
        let first = if monitors.len() > 1 { 0 } else { -1 };
        HostControl {
            control: Arc::new(AtomicBool::new(control)),
            stop: Arc::new(AtomicBool::new(false)),
            quality: Arc::new(AtomicU8::new(1)),
            fps_cap: Arc::new(AtomicU8::new(60)),
            screen: Arc::new(AtomicI32::new(first)),
            desktop,
            monitors: Arc::new(monitors),
            admin_in_front: Arc::new(AtomicBool::new(false)),
            video: Arc::new(AtomicBool::new(false)),
            pyrowave: Arc::new(AtomicBool::new(false)),
            prefer: Arc::new(AtomicU8::new(0)),
            listen: Arc::new(AtomicBool::new(false)),
            audio: None,
            clipboard: None,
            apps: None,
            single_app: false,
            app: Arc::new(std::sync::Mutex::new(AppShare { send_list: true, ..Default::default() })),
        }
    }

    /// The program being shared: None when this session shares the screen, Some("") while the viewer is
    /// still choosing, else its name.
    pub fn shared_app(&self) -> Option<String> {
        self.single_app.then(|| self.app.lock().unwrap().name.clone())
    }

    /// The process id of the shared program (for the sound).
    fn app_pid(&self) -> Option<u32> {
        self.app.lock().unwrap().chosen.map(|(_, pid)| pid)
    }

    fn choice(&self) -> CodecChoice {
        CodecChoice::from_u8(self.prefer.load(Ordering::Relaxed))
    }

    /// The picture formats besides JPEG this host may send now (told to the viewer).
    fn offered(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.pyrowave.load(Ordering::Relaxed) {
            v.push("pyrowave".to_string());
        }
        if self.video.load(Ordering::Relaxed) {
            v.push("h264".to_string());
        }
        v
    }

    /// The area being shared, in desktop pixels (None = the whole desktop; in "Single app" the window's zone).
    fn area(&self) -> Option<Area> {
        if self.single_app {
            return self.app.lock().unwrap().zone;
        }
        let i = self.screen.load(Ordering::Relaxed);
        self.monitors.get(usize::try_from(i).ok()?).map(|m| (m.x, m.y, m.w, m.h))
    }
}

/// A position on the shared monitor (0..1) as a position on the whole desktop (0..1), which is
/// what Windows expects for absolute mouse moves.
pub fn to_desktop(x: f32, y: f32, area: Option<(i32, i32, i32, i32)>, desktop: (i32, i32, i32, i32)) -> (f32, f32) {
    let (Some((ax, ay, aw, ah)), (dx, dy, dw, dh)) = (area, desktop) else { return (x, y) };
    if dw <= 0 || dh <= 0 {
        return (x, y);
    }
    let px = ax as f32 + x * aw as f32;
    let py = ay as f32 + y * ah as f32;
    (((px - dx as f32) / dw as f32).clamp(0.0, 1.0), ((py - dy as f32) / dh as f32).clamp(0.0, 1.0))
}

/// The widest wheel step (in lines) taken from the viewer, either way.
const WHEEL_MAX: f32 = 30.0;

/// Check an input event from the viewer before it is applied: positions that aren't numbers are
/// dropped and the others kept inside the screen, the wheel is limited, and key codes that can't
/// be a key (0 to 7 are mouse buttons, 255 is reserved) are ignored.
pub fn sanitize(ev: InputEvent) -> Option<InputEvent> {
    match ev {
        InputEvent::Move { x, y } if x.is_finite() && y.is_finite() => Some(InputEvent::Move { x: x.clamp(0.0, 1.0), y: y.clamp(0.0, 1.0) }),
        InputEvent::Wheel { dy, dx } if dy.is_finite() && dx.is_finite() => {
            Some(InputEvent::Wheel { dy: dy.clamp(-WHEEL_MAX, WHEEL_MAX), dx: dx.clamp(-WHEEL_MAX, WHEEL_MAX) })
        }
        InputEvent::Move { .. } | InputEvent::Wheel { .. } => None,
        InputEvent::Key { vk, .. } if !(0x08..=0xFE).contains(&vk) => None,
        ev => Some(ev),
    }
}

/// While a session runs the shared PC (and its screen) must not go to sleep. Windows is told again
/// when this is dropped, whichever way the session ends.
struct KeepAwake;

impl KeepAwake {
    fn new() -> KeepAwake {
        #[cfg(windows)]
        // SAFETY: plain flags, no pointers.
        unsafe {
            use windows_sys::Win32::System::Power::*;
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        KeepAwake
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: plain flags, no pointers.
        unsafe {
            windows_sys::Win32::System::Power::SetThreadExecutionState(windows_sys::Win32::System::Power::ES_CONTINUOUS);
        }
    }
}

/// Tell the viewer it was let in (with the monitors it can choose from).
pub fn accept(ch: &RemoteChannel, control: bool, ctl: &HostControl) -> io::Result<()> {
    // (One program only: the viewer isn't told how the PC's screens are laid out.)
    let whole = !ctl.single_app;
    let a = Accepted {
        control,
        screen_w: if whole { ctl.desktop.2.max(0) as u32 } else { 0 },
        screen_h: if whole { ctl.desktop.3.max(0) as u32 } else { 0 },
        monitors: if whole { ctl.monitors.to_vec() } else { Vec::new() },
        screen: if whole { ctl.screen.load(Ordering::Relaxed) } else { -1 },
        codecs: ctl.offered(),
        audio: ctl.audio.is_some(),
        clip: ctl.clipboard.is_some(),
        apps: ctl.apps.is_some(),
    };
    ch.send_msg(b'A', &serde_json::to_vec(&a).unwrap(), &[])
}

/// Tell the viewer no (and close).
pub fn deny(ch: &RemoteChannel, reason: &str) {
    let _ = ch.send_msg(b'X', &serde_json::to_vec(&Reason { reason: reason.into() }).unwrap(), &[]);
    std::thread::sleep(Duration::from_millis(150));
    ch.close();
}

/// Tell the viewer whether mouse and keyboard are allowed now.
pub fn send_control(ch: &RemoteChannel, control: bool) {
    let _ = ch.send_msg(b'C', &serde_json::to_vec(&Control { control }).unwrap(), &[]);
}

/// Compress the given regions of a BGRA frame (in parallel when there's enough work).
/// Returns the piece list and all JPEG data one after another.
pub fn encode_regions(frame: &[u8], width: u32, rects: &[Rect], q: u8, sharp: bool) -> Option<(Vec<Patch>, Vec<u8>)> {
    let mut items = Vec::new();
    for r in rects {
        let mut y = r.y;
        while y < r.y + r.h {
            let h = BAND.min(r.y + r.h - y);
            items.push(Rect { x: r.x, y, w: r.w, h });
            y += h;
        }
    }
    let encode = |r: &Rect| frames::encode_jpeg_bgra(&frames::crop_bgra(frame, width, *r), r.w, r.h, q, sharp).ok();
    let area: u64 = items.iter().map(|r| r.w as u64 * r.h as u64).sum();
    let n = max_parallel();
    let jpegs: Vec<Option<Vec<u8>>> = if n == 1 || items.len() == 1 || area < 150_000 {
        items.iter().map(encode).collect()
    } else {
        let mut out: Vec<Option<Vec<u8>>> = vec![None; items.len()];
        let per = items.len().div_ceil(n);
        std::thread::scope(|s| {
            for (slots, part) in out.chunks_mut(per).zip(items.chunks(per)) {
                let encode = &encode;
                s.spawn(move || {
                    for (slot, r) in slots.iter_mut().zip(part) {
                        *slot = encode(r);
                    }
                });
            }
        });
        out
    };
    let mut patches = Vec::with_capacity(items.len());
    let mut data = Vec::new();
    for (r, j) in items.iter().zip(jpegs) {
        let j = j?;
        patches.push(Patch { x: r.x, y: r.y, w: r.w, h: r.h, len: j.len() as u32 });
        data.extend_from_slice(&j);
    }
    Some((patches, data))
}

/// Host: send the PC's sound while the viewer wants it (`ctl.listen`); it is captured only then.
fn send_audio(ch: &RemoteChannel, ctl: &HostControl, source: &audio::Source, ended: &AtomicBool) {
    let head = serde_json::to_vec(&AudioHead { rate: audio::RATE, ch: audio::CHANNELS }).unwrap();
    // Half a second at most: sound that can't be sent in time is dropped, not delayed.
    let (tx, rx) = crossbeam_channel::bounded::<Vec<i16>>(25);
    let mut capture: Option<Box<dyn Send>> = None;
    let mut failed = false;
    while !ended.load(Ordering::Relaxed) && !ctl.stop.load(Ordering::Relaxed) {
        let want = ctl.listen.load(Ordering::Relaxed);
        if !want {
            (capture, failed) = (None, false);
            while rx.try_recv().is_ok() {}
        } else if capture.is_none() && !failed {
            let tx = tx.clone();
            match source(Box::new(move |pcm| drop(tx.try_send(pcm))), ctl.app_pid()) {
                Ok(c) => capture = Some(c),
                Err(_) => {
                    failed = true;
                    let _ = ch.send_msg(b'N', &serde_json::to_vec(&AudioState { audio: false }).unwrap(), &[]);
                }
            }
        }
        // Pure digital silence isn't sent: the viewer fills the gap with silence anyway.
        if let Ok(pcm) = rx.recv_timeout(Duration::from_millis(50))
            && want
            && !audio::is_silent(&pcm)
            && ch.send_msg(b'M', &head, &audio::encode_packet(&pcm)).is_err()
        {
            break;
        }
    }
}

/// "Single app": the viewer chose a window (0 = back to the list). Only a window of the last list that is
/// still there and still fit to share counts; anything else is ignored.
fn choose_app(ctl: &HostControl, hwnd: u64) {
    let Some(ws) = &ctl.apps else { return };
    if hwnd == 0 {
        let mut a = ctl.app.lock().unwrap();
        (a.chosen, a.zone, a.send_list) = (None, None, true);
        a.name.clear();
        return;
    }
    if !ctl.app.lock().unwrap().listed.contains(&hwnd) {
        return;
    }
    let all = ws.windows(true);
    let Some(w) = app_candidates(&all, std::process::id()).into_iter().find(|w| w.hwnd == hwnd) else { return };
    {
        let mut a = ctl.app.lock().unwrap();
        a.chosen = Some((w.hwnd, w.pid));
        a.name = if w.exe.is_empty() { w.title.clone() } else { w.exe.strip_suffix(".exe").unwrap_or(&w.exe).to_string() };
        (a.zone, a.resize) = (None, None);
    }
    ws.raise(hwnd);
}

/// "Single app": may this input be applied? Only while a window is shared (positions mean positions in its
/// picture). A click or a key first brings that program to the front, so it doesn't land on something else.
fn app_input_ok(ctl: &HostControl, ev: &InputEvent) -> bool {
    let (zone, chosen) = {
        let a = ctl.app.lock().unwrap();
        (a.zone, a.chosen)
    };
    let (Some(_), Some((hwnd, pid)), Some(ws)) = (zone, chosen, &ctl.apps) else { return false };
    if matches!(ev, InputEvent::Button { down: true, .. } | InputEvent::Key { .. } | InputEvent::Text { .. }) && ws.foreground_pid() != pid {
        ws.raise(hwnd);
    }
    true
}

/// Send the windows that can be shared, and remember which: the viewer can only choose from this list.
fn send_app_list(ch: &RemoteChannel, ws: &dyn WindowSystem, app: &std::sync::Mutex<AppShare>) -> io::Result<()> {
    let all = ws.windows(true);
    let (mut apps, mut data, mut listed) = (Vec::new(), Vec::new(), Vec::new());
    for w in app_candidates(&all, std::process::id()) {
        let icon = ws.icon(w.hwnd).filter(|p| p.len() <= APP_ICON_MAX).unwrap_or_default();
        apps.push(AppItem {
            hwnd: w.hwnd,
            pid: w.pid,
            title: w.title.chars().take(200).collect(),
            exe: w.exe.clone(),
            w: w.rect.2 as u32,
            h: w.rect.3 as u32,
            min: w.minimized,
            icon_len: icon.len() as u32,
        });
        data.extend_from_slice(&icon);
        listed.push(w.hwnd);
    }
    app.lock().unwrap().listed = listed;
    ch.send_msg(b'a', &serde_json::to_vec(&AppList { apps }).unwrap(), &data)
}

/// What the host does with a "Single app" session this round.
enum AppStep {
    /// Take a picture of this part of the desktop.
    Show(Area),
    /// Nothing to show now (the viewer is choosing, the window is coming back from minimized).
    Wait,
    /// The program is gone.
    Closed,
}

/// One round of a "Single app" session: send the list when it is due, find the chosen window again (it may have
/// moved or opened a menu), restore it when minimized, apply a resize the viewer has finished asking for, and
/// work out the zone to show. `gone` = since when the window has been missing.
fn app_step(ch: &RemoteChannel, ctl: &HostControl, gone: &mut Option<Instant>) -> AppStep {
    let Some(ws) = ctl.apps.as_deref() else { return AppStep::Wait };
    if std::mem::take(&mut ctl.app.lock().unwrap().send_list) {
        let _ = send_app_list(ch, ws, &ctl.app);
    }
    let Some((hwnd, pid)) = ctl.app.lock().unwrap().chosen else { return AppStep::Wait };
    let all = ws.windows(false);
    let Some(me) = all.iter().find(|w| w.hwnd == hwnd && w.pid == pid && w.shown) else {
        ctl.app.lock().unwrap().zone = None;
        // (A program may swap its window for a moment: it is gone only after a second.)
        return if gone.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(1) { AppStep::Closed } else { AppStep::Wait };
    };
    *gone = None;
    if me.minimized {
        ctl.app.lock().unwrap().zone = None;
        ws.raise(hwnd);
        return AppStep::Wait;
    }
    let resize = {
        let mut a = ctl.app.lock().unwrap();
        if a.resize.is_some_and(|(_, _, at)| at.elapsed() >= RESIZE_AFTER) { a.resize.take() } else { None }
    };
    if let Some((w, h, _)) = resize {
        let (w, h) = resize_target(w, h, ctl.desktop);
        ws.resize(hwnd, w, h);
    }
    let zone = app_zone(me.rect, &zone_windows(&all, hwnd, pid), ctl.desktop);
    ctl.app.lock().unwrap().zone = zone;
    zone.map_or(AppStep::Wait, AppStep::Show)
}

/// Run the host side until the viewer leaves or `ctl.stop` is set.
///
/// `capture(area, max_width, buffer)` fills `buffer` with that part of the desktop (None = all)
/// as BGRA, at most `max_width` wide, and returns its size and whether it changed (`Some(false)`
/// = certainly not, so nothing is compared or sent; `None` = can't tell); `inject` applies the
/// viewer's input (only while control is on). Only the parts of the screen that changed since the last picture are
/// compressed and sent; an unchanged screen costs almost nothing. Returns why it ended.
pub fn run_host(
    ch: RemoteChannel,
    ctl: HostControl,
    mut capture: impl FnMut(Option<Area>, u32, &mut Vec<u8>) -> Option<(u32, u32, Option<bool>)>,
    inject: Arc<dyn Fn(&InputEvent) + Send + Sync>,
) -> String {
    let _awake = KeepAwake::new();
    let last_ack = Arc::new(AtomicU64::new(0));
    let ended = Arc::new(AtomicBool::new(false));
    let reason = Arc::new(std::sync::Mutex::new(String::from("The session ended.")));
    // The viewer answers every picture and keep-alive (at least every 2 s): 12 s of silence = gone.
    ch.set_read_timeout(Some(Duration::from_secs(12)));
    let clip = ctl.clipboard.as_ref().and_then(|open| open()).map(|cb| ClipSync::new(ch.clone(), cb));
    // Reader: input, acknowledgements, quality, goodbye.
    {
        let (ch, ctl, last_ack, ended, reason, clip) =
            (ch.clone(), ctl.clone(), last_ack.clone(), ended.clone(), reason.clone(), clip.clone());
        std::thread::spawn(move || {
            while !ended.load(Ordering::Relaxed) {
                match ch.recv_msg() {
                    Ok((b'I', json, _)) => {
                        if ctl.control.load(Ordering::Relaxed)
                            && let Ok(ev) = serde_json::from_slice::<InputEvent>(&json)
                            && let Some(mut ev) = sanitize(ev)
                            && (!ctl.single_app || app_input_ok(&ctl, &ev))
                        {
                            if let InputEvent::Move { x, y } = &mut ev {
                                (*x, *y) = to_desktop(*x, *y, ctl.area(), ctl.desktop);
                            }
                            inject(&ev);
                        }
                    }
                    // (One program only: the viewer can't look at the monitors.)
                    Ok((b'S', json, _)) if !ctl.single_app => {
                        if let Ok(sc) = serde_json::from_slice::<Screen>(&json) {
                            let ok = sc.index == -1 || usize::try_from(sc.index).is_ok_and(|i| i < ctl.monitors.len());
                            if ok {
                                ctl.screen.store(sc.index, Ordering::Relaxed);
                            }
                        }
                    }
                    Ok((b'K', json, _)) => {
                        if let Ok(s) = serde_json::from_slice::<Seq>(&json) {
                            last_ack.fetch_max(s.seq, Ordering::Relaxed);
                        }
                    }
                    Ok((b'Q', json, _)) => {
                        if let Ok(q) = serde_json::from_slice::<Quality>(&json) {
                            ctl.quality.store(level_of(&q), Ordering::Relaxed);
                            if q.fps > 0 {
                                ctl.fps_cap.store(q.fps.clamp(5, 120) as u8, Ordering::Relaxed);
                            }
                        }
                    }
                    Ok((b'T', json, _)) => {
                        // Ping: the answer goes back as it came (the viewer's own clock).
                        if serde_json::from_slice::<Ping>(&json).is_ok() {
                            let _ = ch.send_msg(b'O', &json, &[]);
                        }
                    }
                    Ok((b'J', _, _)) => ctl.video.store(false, Ordering::Relaxed),
                    Ok((b'R', _, _)) => ctl.pyrowave.store(false, Ordering::Relaxed),
                    Ok((b'U', json, _)) => {
                        if let Ok(p) = serde_json::from_slice::<CodecPick>(&json) {
                            ctl.prefer.store(CodecChoice::from_key(&p.codec) as u8, Ordering::Relaxed);
                        }
                    }
                    Ok((b'L', json, _)) => {
                        if let Ok(l) = serde_json::from_slice::<Listen>(&json) {
                            ctl.listen.store(l.on, Ordering::Relaxed);
                        }
                    }
                    Ok((b'Y', json, data)) => {
                        // Only while the viewer may use this PC, and never once the session is stopped.
                        if let Some(clip) = &clip
                            && ctl.control.load(Ordering::Relaxed)
                            && !ctl.stop.load(Ordering::Relaxed)
                        {
                            clip.receive(&json, &data);
                        }
                    }
                    // "Single app": the list again, a window chosen (0 = back to the list), a resize.
                    Ok((b'g', _, _)) if ctl.single_app => ctl.app.lock().unwrap().send_list = true,
                    Ok((b'h', json, _)) if ctl.single_app => {
                        if let Ok(p) = serde_json::from_slice::<AppPick>(&json) {
                            choose_app(&ctl, p.hwnd);
                        }
                    }
                    Ok((b'z', json, _)) if ctl.single_app => {
                        if let Ok(z) = serde_json::from_slice::<AppSize>(&json) {
                            ctl.app.lock().unwrap().resize = Some((z.w, z.h, Instant::now()));
                        }
                    }
                    Ok((b'B', _, _)) => {
                        *reason.lock().unwrap() = "The other computer ended the session.".into();
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        *reason.lock().unwrap() = "The connection was lost.".into();
                        break;
                    }
                }
            }
            ended.store(true, Ordering::Relaxed);
        });
    }
    // The clipboard: looked at while the viewer may use this PC (a change made while paused is not sent later).
    if let Some(clip) = clip {
        let (control, stop, ended) = (ctl.control.clone(), ctl.stop.clone(), ended.clone());
        watch_clipboard(clip, move || control.load(Ordering::Relaxed), move || ended.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed));
    }
    // The sound, when this PC has a source for it.
    if let Some(source) = ctl.audio.clone() {
        let (ch, ctl, ended) = (ch.clone(), ctl.clone(), ended.clone());
        std::thread::spawn(move || send_audio(&ch, &ctl, &source, &ended));
    }
    // Sender: the changed parts of the screen.
    let mut seq = 0u64;
    let mut cur: Vec<u8> = Vec::new();
    let mut prev: Vec<u8> = Vec::new();
    let mut prev_size = (0u32, 0u32);
    let mut last_sent = Instant::now();
    let mut last_change = Instant::now();
    let mut last_control = ctl.control.load(Ordering::Relaxed);
    let mut warning: Option<String> = None;
    let mut warning_checked = Instant::now() - Duration::from_secs(5);
    let mut gone: Option<Instant> = None;
    let mut app_closed = false;
    let mut enc = Encoders::default();
    // Adaptive rate: the share (percent) of the preset's H.264 bit rate / JPEG quality used now, since
    // when the queue towards the viewer has been quiet, and when the share last changed.
    let (mut pct, mut calm_since, mut rate_changed, mut slow_sends) = (100u32, Instant::now(), Instant::now(), 0u32);
    while !ended.load(Ordering::Relaxed) && !ctl.stop.load(Ordering::Relaxed) {
        // Tell the viewer when Windows blocks remote control (UAC prompt, lock screen,
        // administrator window in front) and when it's fine again.
        if warning_checked.elapsed() > Duration::from_millis(700) {
            warning_checked = Instant::now();
            ctl.admin_in_front.store(crate::platform::admin_window_in_front(), Ordering::Relaxed);
            let now = crate::platform::remote_blocker();
            if now != warning {
                warning = now;
                let _ = ch.send_msg(b'W', &serde_json::to_vec(&Warning { text: warning.clone() }).unwrap(), &[]);
            }
        }
        let t0 = Instant::now();
        let level = ctl.quality.load(Ordering::Relaxed);
        let (max_w, preset_fps, preset_q) = quality_preset(level);
        let fps = preset_fps.min(u32::from(ctl.fps_cap.load(Ordering::Relaxed))).max(1);
        let kbps = (video_kbps(level) * pct / 100).max(1);
        let control = ctl.control.load(Ordering::Relaxed);
        if control != last_control {
            send_control(&ch, control);
            last_control = control;
        }
        // Don't run ahead of the viewer: at most two pictures on the way. While the viewer unpacks
        // one, the next is already being taken and sent (smoother), but no queue builds up.
        let wait_start = Instant::now();
        while seq >= last_ack.load(Ordering::Relaxed) + IN_FLIGHT
            && wait_start.elapsed() < Duration::from_secs(3)
            && !ended.load(Ordering::Relaxed)
            && !ctl.stop.load(Ordering::Relaxed)
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        let waited = wait_start.elapsed();
        let mut sent_in = Duration::ZERO;
        let mut precise = false;
        // "Single app": the zone of the shared window (found again every picture), or nothing to show yet.
        let mut area = None;
        let mut idle = false;
        if ctl.single_app {
            match app_step(&ch, &ctl, &mut gone) {
                AppStep::Show(zone) => area = Some(zone),
                AppStep::Wait => idle = true,
                AppStep::Closed => {
                    app_closed = true;
                    let _ = ch.send_msg(b'B', &serde_json::to_vec(&Reason { reason: APP_CLOSED.into() }).unwrap(), &[]);
                    break;
                }
            }
        } else {
            area = ctl.area();
        }
        if !idle
            && let Some((w, h, hint)) = capture(area, max_w, &mut cur)
            && cur.len() >= (w as usize) * (h as usize) * 4
        {
            precise = hint.is_some();
            let full = Rect { x: 0, y: 0, w, h };
            let mut rects = if (w, h) != prev_size || prev.len() != cur.len() {
                vec![full]
            } else if hint == Some(false) {
                Vec::new() // the graphics card says nothing changed: no comparing, no sending
            } else {
                let (cols, rows, changed) = frames::changed_tiles(&prev, &cur, w, h, TILE);
                frames::merge_tiles(cols, rows, &changed, TILE, w, h)
            };
            // Video: (re)start the encoder for this size and quality, switch codec when the viewer
            // chose one, or go back to JPEG (then one whole picture follows).
            let (vw, vh) = (w & !1, h & !1);
            if enc.update(&ctl, &ch, (vw, vh), fps, level, kbps) {
                rects = vec![full];
            }
            let mut frac = frames::area_fraction(&rects, w, h);
            if frac > FULL_ABOVE {
                rects = vec![full];
            }
            if !rects.is_empty() || last_sent.elapsed() > Duration::from_secs(2) {
                // A changed screen goes out as one video picture.
                let mut sent_video = false;
                if !rects.is_empty() && enc.codec() != Codec::Jpeg {
                    let picture = if (vw, vh) == (w, h) {
                        enc.encode(&cur)
                    } else {
                        enc.encode(&frames::crop_bgra(&cur, w, Rect { x: 0, y: 0, w: vw, h: vh }))
                    };
                    match picture {
                        Some((codec, key, Ok(data))) => {
                            sent_video = true;
                            if !data.is_empty() {
                                seq += 1;
                                let head = VideoHead { seq, w: vw, h: vh, key };
                                let tag = if codec == Codec::PyroWave { b'P' } else { b'V' };
                                let t_send = Instant::now();
                                let sent = ch.send_msg(tag, &serde_json::to_vec(&head).unwrap(), &data);
                                sent_in = t_send.elapsed();
                                if sent.is_err() {
                                    *reason.lock().unwrap() = "The connection was lost.".into();
                                    break;
                                }
                                last_sent = Instant::now();
                                last_change = Instant::now();
                            }
                        }
                        Some((codec, _, Err(_))) => {
                            // That codec is out for the rest of the session: the next one, or JPEG, takes over.
                            let flag = if codec == Codec::PyroWave { &ctl.pyrowave } else { &ctl.video };
                            flag.store(false, Ordering::Relaxed);
                            enc.update(&ctl, &ch, (vw, vh), fps, level, kbps);
                            rects = vec![full];
                            frac = 1.0;
                        }
                        None => {}
                    }
                    if sent_video {
                        std::mem::swap(&mut prev, &mut cur);
                        prev_size = (w, h);
                    }
                }
                if !sent_video {
                    // A queue building up lowers the quality (and the extra sharpness of small changes stops).
                    let q = (u32::from(preset_q) * pct / 100).max(ADAPT_MIN_JPEG.min(u32::from(preset_q))) as u8;
                    // Small changes (typing, a menu) get extra sharpness: they're cheap anyway.
                    let (q, sharp) = if pct < 100 {
                        (q, false)
                    } else if frac < 0.05 {
                        (q.max(88), true)
                    } else if frac < 0.25 {
                        ((q + 8).min(90), level == 2)
                    } else {
                        (q, level == 2)
                    };
                    let Some((patches, data)) = encode_regions(&cur, w, &rects, q, sharp) else {
                        *reason.lock().unwrap() = "The screen picture couldn't be compressed.".into();
                        break;
                    };
                    seq += 1;
                    let head = FrameHead { seq, w, h, rects: Some(patches) };
                    let t_send = Instant::now();
                    let sent = ch.send_msg(b'F', &serde_json::to_vec(&head).unwrap(), &data);
                    sent_in = t_send.elapsed();
                    if sent.is_err() {
                        *reason.lock().unwrap() = "The connection was lost.".into();
                        break;
                    }
                    last_sent = Instant::now();
                    if !rects.is_empty() {
                        last_change = Instant::now();
                    }
                    std::mem::swap(&mut prev, &mut cur);
                    prev_size = (w, h);
                }
            }
        }
        // No picture at all (e.g. the lock screen or a UAC prompt is showing): still say "I'm here".
        if last_sent.elapsed() > Duration::from_secs(2) && (prev_size != (0, 0) || ctl.single_app) {
            seq += 1;
            let head = FrameHead { seq, w: prev_size.0, h: prev_size.1, rects: Some(Vec::new()) };
            if ch.send_msg(b'F', &serde_json::to_vec(&head).unwrap(), &[]).is_err() {
                *reason.lock().unwrap() = "The connection was lost.".into();
                break;
            }
            last_sent = Instant::now();
        }
        // Adaptive rate: a queue building up lowers it a step, a quiet stretch lets it climb back.
        let floor = match enc.codec() {
            Codec::H264 => ADAPT_MIN_KBPS * 100 / video_kbps(level),
            Codec::Jpeg => ADAPT_MIN_JPEG * 100 / u32::from(preset_q),
            Codec::PyroWave => 100, // (its budget stays as the preset says)
        };
        if !sent_in.is_zero() {
            slow_sends = if sent_in > SLOW_SEND { slow_sends + 1 } else { 0 };
        }
        let congested = is_congested(waited, slow_sends);
        if congested {
            calm_since = Instant::now();
        }
        let next = adapt_rate(pct, 100, floor, congested, calm_since.elapsed(), rate_changed.elapsed());
        if next != pct {
            (pct, rate_changed) = (next, Instant::now());
        }
        // Full speed while things move. A calm screen is checked ~12 times a second when looking
        // costs a full copy (GDI); with the graphics card's change reports looking is almost free.
        let period = if !precise && last_change.elapsed() > Duration::from_secs(1) {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(1000 / fps as u64)
        };
        // (Time spent waiting for the viewer or for the network isn't work: resting for it again would idle a slow link.)
        let work = t0.elapsed().saturating_sub(waited + sent_in);
        let rest = period.saturating_sub(work).max(work);
        std::thread::sleep(rest);
    }
    let stopped = ctl.stop.load(Ordering::Relaxed);
    if stopped {
        let _ = ch.send_msg(b'B', &serde_json::to_vec(&Reason { reason: "The shared computer stopped the session.".into() }).unwrap(), &[]);
    }
    ended.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(100));
    ch.close();
    if app_closed {
        // (The viewer hanging up right after doesn't change why it ended.)
        return APP_CLOSED.into();
    }
    if stopped {
        // (The viewer hanging up right after doesn't change why it ended.)
        return "You stopped sharing your screen.".into();
    }
    reason.lock().unwrap().clone()
}

// ----------------------------------------------------------------- viewer

/// The other computer's screen as the viewer sees it, kept up to date by [`run_viewer`].
/// The window copies only the `dirty` regions to the graphics card.
#[derive(Default)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    /// RGBA pixels (alpha always 255).
    pub rgba: Vec<u8>,
    /// Regions changed since the window last took them.
    pub dirty: Vec<Rect>,
    /// The size changed (or it's the first picture): take everything.
    pub resized: bool,
    /// The whole picture already turned into texture pixels here, so the window only uploads it.
    /// One picture waits at most; a newer one is written over it (only the latest is kept).
    pub image: Option<egui::ColorImage>,
    /// Pictures received so far.
    pub frames: u64,
    /// "H.264 · <encoder> (hardware)" or "PyroWave" while the host sends video; empty = JPEG pictures.
    pub codec: String,
    /// How pictures arrive now.
    pub kind: Codec,
    /// The short label for the toolbar: "PyroWave", "H.264 · NVENC" or "JPEG" (empty before the first news).
    pub chip: String,
    /// The picture formats besides JPEG the host may send ("pyrowave", "h264"); empty for an older host.
    pub host_codecs: Vec<String>,
    /// The window's wish: play the host's sound. The viewer clears it when this device can't play sound.
    pub audio_on: bool,
    /// The host can send its sound (false again when its capture failed).
    pub host_audio: bool,
    /// The host shares its clipboard.
    pub host_clip: bool,
    /// Opens this device's clipboard for sharing (None = it isn't shared).
    pub clipboard: Option<ClipboardMaker>,
    /// This session is "Single app" (the request said so): a host that can't share one program is left at once.
    pub app: bool,
    /// The window's wish: the clipboards are shared right now (the switch is on and the PC is controlled).
    pub clip_on: bool,
    /// Bytes of screen pictures received so far (the window turns this into Mbit/s).
    pub bytes: u64,
    /// The last measured round trip to the host (None until the first answer).
    pub rtt: Option<Duration>,
}

impl Canvas {
    /// The host sends JPEG pictures.
    fn use_jpeg(&mut self) {
        self.kind = Codec::Jpeg;
        self.chip = "JPEG".into();
        self.codec.clear();
    }

    fn resize(&mut self, w: u32, h: u32) {
        if (w, h) != (self.width, self.height) || self.rgba.len() != (w as usize) * (h as usize) * 4 {
            self.width = w;
            self.height = h;
            self.rgba = vec![255; (w as usize) * (h as usize) * 4];
            self.resized = true;
            self.dirty.clear();
        }
    }

    /// Take a whole new RGBA picture (video): everything is dirty.
    fn set_picture(&mut self, w: u32, h: u32, rgba: Vec<u8>) {
        if rgba.len() != (w as usize) * (h as usize) * 4 {
            return;
        }
        let same = (w, h) == (self.width, self.height);
        (self.width, self.height, self.rgba) = (w, h, rgba);
        if !same {
            self.dirty.clear();
        }
        // A whole new picture: take everything, whichever way it arrives.
        self.resized = true;
        self.frames += 1;
        self.prepare_whole();
    }

    /// Turn the whole picture into texture pixels here in the session thread, so the window thread
    /// only uploads it. A picture still waiting for a slow window is written over, never queued.
    fn prepare_whole(&mut self) {
        if !(self.resized || self.dirty.len() > 48) {
            return;
        }
        let size = [self.width as usize, self.height as usize];
        if size[0] * size[1] * 4 != self.rgba.len() {
            return;
        }
        let img = self.image.get_or_insert_with(|| egui::ColorImage {
            size,
            source_size: egui::vec2(size[0] as f32, size[1] as f32),
            pixels: Vec::with_capacity(size[0] * size[1]),
        });
        img.size = size;
        img.source_size = egui::vec2(size[0] as f32, size[1] as f32);
        img.pixels.clear();
        img.pixels.extend(self.rgba.chunks_exact(4).map(|p| egui::Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])));
    }

    /// Copy an RGB picture into the canvas at (x, y).
    fn paste_rgb(&mut self, x: u32, y: u32, w: u32, h: u32, rgb: &[u8]) {
        if x + w > self.width || y + h > self.height || rgb.len() < (w as usize) * (h as usize) * 3 {
            return;
        }
        let stride = self.width as usize * 4;
        for row in 0..h as usize {
            let src = &rgb[row * w as usize * 3..(row + 1) * w as usize * 3];
            let start = (y as usize + row) * stride + x as usize * 4;
            let dst = &mut self.rgba[start..start + w as usize * 4];
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        if !self.resized {
            self.dirty.push(Rect { x, y, w, h });
        }
    }
}

fn decode_rgb(jpeg: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?.into_rgb8();
    Some((img.width(), img.height(), img.into_raw()))
}

/// Unpack one picture message into the canvas (pieces decoded in parallel when large).
fn apply_frame(canvas: &std::sync::Mutex<Canvas>, head: &FrameHead, data: &[u8]) {
    match &head.rects {
        // Older versions send one whole JPEG.
        None => {
            if let Some((w, h, rgb)) = decode_rgb(data) {
                let mut c = canvas.lock().unwrap();
                c.resize(w, h);
                c.paste_rgb(0, 0, w, h, &rgb);
                c.frames += 1;
                c.prepare_whole();
            }
        }
        // Only "I'm here": nothing to draw (and the size may be the video's, 1 pixel smaller).
        Some(patches) if patches.is_empty() => {}
        Some(patches) => {
            let mut parts = Vec::with_capacity(patches.len());
            let mut at = 0usize;
            for p in patches {
                let end = at + p.len as usize;
                if end > data.len() {
                    return;
                }
                parts.push((p, &data[at..end]));
                at = end;
            }
            let area: u64 = patches.iter().map(|p| p.w as u64 * p.h as u64).sum();
            let n = max_parallel();
            let decoded: Vec<Option<(u32, u32, Vec<u8>)>> = if n == 1 || parts.len() == 1 || area < 150_000 {
                parts.iter().map(|(_, d)| decode_rgb(d)).collect()
            } else {
                let mut out: Vec<Option<(u32, u32, Vec<u8>)>> = vec![None; parts.len()];
                let per = parts.len().div_ceil(n);
                std::thread::scope(|s| {
                    for (slots, chunk) in out.chunks_mut(per).zip(parts.chunks(per)) {
                        s.spawn(move || {
                            for (slot, (_, d)) in slots.iter_mut().zip(chunk) {
                                *slot = decode_rgb(d);
                            }
                        });
                    }
                });
                out
            };
            let mut c = canvas.lock().unwrap();
            c.resize(head.w, head.h);
            for ((p, _), d) in parts.iter().zip(decoded) {
                if let Some((w, h, rgb)) = d
                    && (w, h) == (p.w, p.h)
                {
                    c.paste_rgb(p.x, p.y, w, h, &rgb);
                }
            }
            if !patches.is_empty() {
                c.frames += 1;
                c.prepare_whole();
            }
        }
    }
}

/// Decode one video picture, starting a new decoder when the size changed (the host then starts
/// a new stream too). Ok(None) = no picture out yet.
fn decode_video(
    decoder: &mut Option<(crate::video::H264Decoder, (u32, u32))>,
    head: &VideoHead,
    data: &[u8],
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    if decoder.as_ref().is_none_or(|(_, size)| *size != (head.w, head.h)) {
        *decoder = Some((crate::video::H264Decoder::new()?, (head.w, head.h)));
    }
    let (dec, _) = decoder.as_mut().ok_or("no decoder")?;
    dec.decode(data)
}

/// Decode one PyroWave picture, starting a new decoder when the size changed (the host then starts
/// a new encoder too). The sizes are checked by the decoder (a host can't make us allocate gigabytes).
fn decode_pyro(decoder: &mut Option<(crate::pyrowave::PyroDecoder, (u32, u32))>, head: &VideoHead, data: &[u8]) -> Result<Vec<u8>, String> {
    if decoder.as_ref().is_none_or(|(_, size)| *size != (head.w, head.h)) {
        *decoder = Some((crate::pyrowave::PyroDecoder::new(head.w, head.h)?, (head.w, head.h)));
    }
    let (dec, _) = decoder.as_mut().ok_or("no decoder")?;
    dec.decode(data)
}

/// What the viewer hears from the host.
#[derive(Debug)]
pub enum ViewerEvent {
    /// `apps`: the host can share one program ("Single app").
    Accepted { control: bool, screen_w: u32, screen_h: u32, monitors: Vec<Monitor>, screen: i32, apps: bool },
    /// "Single app": the windows of the other PC that can be shared, each with its icon (PNG).
    Apps(Vec<(AppItem, Option<Vec<u8>>)>),
    Denied(String),
    /// The canvas was updated.
    Frame { seq: u64 },
    Control(bool),
    /// Why the picture or the input is stuck on the shared PC (None = fine again).
    Warning(Option<String>),
    /// The connection dropped without anyone ending the session (a network error or silence): the
    /// window may try again. Everything that ends the session on purpose is `Ended` or `Denied`.
    Lost(String),
    Ended(String),
}

/// Viewer side: read from the host until the session ends, keeping `canvas` up to date and
/// handing events to `on_event`. Pictures are acknowledged once applied (that paces the host).
pub fn run_viewer(ch: RemoteChannel, canvas: Arc<std::sync::Mutex<Canvas>>, mut on_event: impl FnMut(ViewerEvent)) {
    ch.set_read_timeout(Some(Duration::from_secs(90))); // the person may take a while to answer
    let mut live = false;
    // The clock the pings are stamped with (the host sends the stamp back).
    let started = Instant::now();
    // H.264: the decoder (and the size it was started for); None after a failure = JPEG.
    let mut decoder: Option<(crate::video::H264Decoder, (u32, u32))> = None;
    let mut video_failed = false;
    // PyroWave: the same, and the same after a failure.
    let mut pyro_decoder: Option<(crate::pyrowave::PyroDecoder, (u32, u32))> = None;
    let mut pyro_failed = false;
    // The host's sound (played from the first packet on) and the shared clipboard.
    let mut player: Option<audio::Player> = None;
    let mut clip: Option<Arc<ClipSync>> = None;
    let done = Arc::new(AtomicBool::new(false));
    loop {
        match ch.recv_msg() {
            Ok((b'A', json, _)) => {
                if let Ok(a) = serde_json::from_slice::<Accepted>(&json) {
                    // A host that doesn't know "Single app" would share the whole screen: leave before a picture is taken.
                    if canvas.lock().unwrap().app && !a.apps {
                        on_event(ViewerEvent::Accepted { control: false, screen_w: 0, screen_h: 0, monitors: Vec::new(), screen: -1, apps: false });
                        on_event(ViewerEvent::Ended(APP_NEEDS_UPDATE.into()));
                        break;
                    }
                    live = true;
                    let (listen, open_clipboard) = {
                        let mut c = canvas.lock().unwrap();
                        c.host_codecs.clone_from(&a.codecs);
                        (c.host_audio, c.host_clip) = (a.audio, a.clip);
                        (a.audio && c.audio_on, c.clipboard.clone().filter(|_| a.clip))
                    };
                    if listen {
                        let _ = send_listen(&ch, true);
                    }
                    if let Some(cb) = open_clipboard.and_then(|open| open()) {
                        let link = ClipSync::new(ch.clone(), cb);
                        let (c, d) = (canvas.clone(), done.clone());
                        watch_clipboard(link.clone(), move || c.lock().unwrap().clip_on, move || d.load(Ordering::Relaxed));
                        clip = Some(link);
                    }
                    // Pictures or keep-alives come at least every 2 s.
                    ch.set_read_timeout(Some(Duration::from_secs(12)));
                    // A ping every 2 s: its answer is the delay shown in the statistics. An older host ignores it.
                    let (ping_ch, d) = (ch.clone(), done.clone());
                    std::thread::spawn(move || {
                        while !d.load(Ordering::Relaxed) {
                            let n = started.elapsed().as_micros() as u64;
                            if ping_ch.send_msg(b'T', &serde_json::to_vec(&Ping { n }).unwrap(), &[]).is_err() {
                                break;
                            }
                            let t = Instant::now();
                            while t.elapsed() < PING_EVERY && !d.load(Ordering::Relaxed) {
                                std::thread::sleep(Duration::from_millis(50));
                            }
                        }
                    });
                    on_event(ViewerEvent::Accepted {
                        control: a.control,
                        screen_w: a.screen_w,
                        screen_h: a.screen_h,
                        monitors: a.monitors,
                        screen: a.screen,
                        apps: a.apps,
                    });
                }
            }
            Ok((b'a', json, data)) => {
                if let Some(list) = parse_apps(&json, &data) {
                    on_event(ViewerEvent::Apps(list));
                }
            }
            Ok((b'X', json, _)) => {
                let r = serde_json::from_slice::<Reason>(&json).map(|r| r.reason).unwrap_or_else(|_| "Not allowed.".into());
                on_event(ViewerEvent::Denied(r));
                break;
            }
            Ok((b'F', json, data)) => {
                if let Ok(h) = serde_json::from_slice::<FrameHead>(&json) {
                    canvas.lock().unwrap().bytes += (json.len() + data.len()) as u64;
                    apply_frame(&canvas, &h, &data);
                    let _ = ch.send_msg(b'K', &serde_json::to_vec(&Seq { seq: h.seq }).unwrap(), &[]);
                    on_event(ViewerEvent::Frame { seq: h.seq });
                }
            }
            Ok((b'V', json, data)) => {
                if let Ok(h) = serde_json::from_slice::<VideoHead>(&json) {
                    canvas.lock().unwrap().bytes += (json.len() + data.len()) as u64;
                    if !video_failed {
                        match decode_video(&mut decoder, &h, &data) {
                            Ok(Some((w, hh, rgba))) => canvas.lock().unwrap().set_picture(w, hh, rgba),
                            Ok(None) => {}
                            Err(_) => {
                                // Ask for JPEG pictures; the host sends a whole one next.
                                video_failed = true;
                                decoder = None;
                                canvas.lock().unwrap().use_jpeg();
                                let _ = ch.send_msg(b'J', b"{}", &[]);
                            }
                        }
                    }
                    let _ = ch.send_msg(b'K', &serde_json::to_vec(&Seq { seq: h.seq }).unwrap(), &[]);
                    on_event(ViewerEvent::Frame { seq: h.seq });
                }
            }
            Ok((b'P', json, data)) => {
                if let Ok(h) = serde_json::from_slice::<VideoHead>(&json) {
                    canvas.lock().unwrap().bytes += (json.len() + data.len()) as u64;
                    if !pyro_failed {
                        match decode_pyro(&mut pyro_decoder, &h, &data) {
                            Ok(rgba) => canvas.lock().unwrap().set_picture(h.w, h.h, rgba),
                            Err(_) => {
                                // Ask for another codec; the host sends a whole picture next.
                                pyro_failed = true;
                                pyro_decoder = None;
                                canvas.lock().unwrap().use_jpeg();
                                let _ = ch.send_msg(b'R', b"{}", &[]);
                            }
                        }
                    }
                    let _ = ch.send_msg(b'K', &serde_json::to_vec(&Seq { seq: h.seq }).unwrap(), &[]);
                    on_event(ViewerEvent::Frame { seq: h.seq });
                }
            }
            Ok((b'E', json, _)) => {
                if let Ok(c) = serde_json::from_slice::<CodecInfo>(&json) {
                    let mut cv = canvas.lock().unwrap();
                    if c.pyrowave && !pyro_failed {
                        (cv.kind, cv.chip, cv.codec) = (Codec::PyroWave, "PyroWave".into(), "PyroWave (GPU wavelet video)".into());
                    } else if c.h264 && !video_failed {
                        cv.kind = Codec::H264;
                        cv.chip = format!("H.264 · {}", short_encoder(&c.name, c.hardware));
                        cv.codec = format!("H.264 · {} ({})", c.name, if c.hardware { "hardware" } else { "software" });
                    } else {
                        cv.use_jpeg();
                    }
                }
            }
            Ok((b'W', json, _)) => {
                if let Ok(w) = serde_json::from_slice::<Warning>(&json) {
                    on_event(ViewerEvent::Warning(w.text));
                }
            }
            Ok((b'O', json, _)) => {
                if let Ok(p) = serde_json::from_slice::<Ping>(&json) {
                    let now = started.elapsed().as_micros() as u64;
                    canvas.lock().unwrap().rtt = Some(Duration::from_micros(now.saturating_sub(p.n)));
                }
            }
            Ok((b'M', json, data)) => {
                let wanted = canvas.lock().unwrap().audio_on;
                if wanted
                    && let Ok(h) = serde_json::from_slice::<AudioHead>(&json)
                    && (h.rate, h.ch) == (audio::RATE, audio::CHANNELS)
                    && let Some(pcm) = audio::decode_packet(&data)
                {
                    if player.is_none() {
                        match audio::Player::start() {
                            Ok(p) => player = Some(p),
                            Err(_) => {
                                // This device can't play it: say so, and the host stops sending.
                                canvas.lock().unwrap().audio_on = false;
                                let _ = send_listen(&ch, false);
                            }
                        }
                    }
                    if let Some(p) = player.as_mut() {
                        p.push(&pcm);
                    }
                }
            }
            Ok((b'N', json, _)) => {
                if serde_json::from_slice::<AudioState>(&json).is_ok_and(|s| !s.audio) {
                    canvas.lock().unwrap().host_audio = false;
                }
            }
            Ok((b'Y', json, data)) => {
                if let Some(link) = &clip
                    && canvas.lock().unwrap().clip_on
                {
                    link.receive(&json, &data);
                }
            }
            Ok((b'C', json, _)) => {
                if let Ok(c) = serde_json::from_slice::<Control>(&json) {
                    on_event(ViewerEvent::Control(c.control));
                }
            }
            Ok((b'B', json, _)) => {
                let r = serde_json::from_slice::<Reason>(&json).map(|r| r.reason).unwrap_or_else(|_| "The session ended.".into());
                on_event(ViewerEvent::Ended(r));
                break;
            }
            Ok(_) => {}
            Err(e) => {
                // Silence before the answer = the person didn't answer; any other failure may be a dropped network.
                on_event(if !live && matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) {
                    ViewerEvent::Ended("Nobody answered the request on the other computer.".into())
                } else {
                    ViewerEvent::Lost("The connection was lost.".into())
                });
                break;
            }
        }
    }
    done.store(true, Ordering::Relaxed);
    ch.close();
}

/// Viewer: send one input event.
pub fn send_input(ch: &RemoteChannel, ev: &InputEvent) -> io::Result<()> {
    ch.send_msg(b'I', &serde_json::to_vec(ev).unwrap(), &[])
}

/// Viewer: show another monitor of the shared PC (-1 = all of them).
pub fn send_screen(ch: &RemoteChannel, index: i32) -> io::Result<()> {
    ch.send_msg(b'S', &serde_json::to_vec(&Screen { index }).unwrap(), &[])
}

/// Viewer: ask for another quality (0 fast, 1 balanced, 2 sharp, `DATA_SAVER`) and say the most
/// pictures per second wanted. Data saver goes out as Balanced plus a flag, so an older host (which
/// doesn't know the flag) still ends up with Balanced.
pub fn send_quality(ch: &RemoteChannel, level: u8, fps: u32) -> io::Result<()> {
    let saver = level == DATA_SAVER;
    let q = Quality { level: if saver { 1 } else { level.min(2) }, saver, fps };
    ch.send_msg(b'Q', &serde_json::to_vec(&q).unwrap(), &[])
}

/// Viewer: ask the host for its sound (or tell it to stop sending it).
pub fn send_listen(ch: &RemoteChannel, on: bool) -> io::Result<()> {
    ch.send_msg(b'L', &serde_json::to_vec(&Listen { on }).unwrap(), &[])
}

/// Viewer: choose the codec for this session (the host follows when it can).
pub fn send_codec_choice(ch: &RemoteChannel, choice: CodecChoice) -> io::Result<()> {
    ch.send_msg(b'U', &serde_json::to_vec(&CodecPick { codec: choice.key().into() }).unwrap(), &[])
}

/// Viewer ("Single app"): ask for the list of windows again.
pub fn send_app_list_request(ch: &RemoteChannel) -> io::Result<()> {
    ch.send_msg(b'g', b"{}", &[])
}

/// Viewer ("Single app"): share this window of the last list (0 = back to the list).
pub fn send_app_pick(ch: &RemoteChannel, hwnd: u64) -> io::Result<()> {
    ch.send_msg(b'h', &serde_json::to_vec(&AppPick { hwnd }).unwrap(), &[])
}

/// Viewer ("Single app"): make the shared window this big (pixels).
pub fn send_app_size(ch: &RemoteChannel, w: u32, h: u32) -> io::Result<()> {
    ch.send_msg(b'z', &serde_json::to_vec(&AppSize { w, h }).unwrap(), &[])
}

/// Viewer: leave the session.
pub fn send_bye(ch: &RemoteChannel) {
    let _ = ch.send_msg(b'B', &serde_json::to_vec(&Reason { reason: "The viewer left.".into() }).unwrap(), &[]);
    std::thread::sleep(Duration::from_millis(100));
    ch.close();
}

// -------------------------------------------------------- input injection

/// One low-level keystroke to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stroke {
    Key { vk: u16, down: bool, extended: bool },
    Unicode { unit: u16, down: bool },
}

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_LWIN: u16 = 0x5B;

/// Keys whose scancode carries the "extended" mark: page/arrow keys, Insert, Delete, Windows keys,
/// the menu key, Print Screen, the right Ctrl and Alt, the numpad "/" and Num Lock.
fn is_extended(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2C | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D | 0x6F | 0x90 | 0xA3 | 0xA5)
}

/// A key press with modifiers: modifiers down, key down, key up, modifiers up.
pub fn plan_key(vk: u16, ctrl: bool, shift: bool, alt: bool, win: bool) -> Vec<Stroke> {
    let mods: Vec<u16> = [(ctrl, VK_CONTROL), (shift, VK_SHIFT), (alt, VK_MENU), (win, VK_LWIN)]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, k)| k)
        .collect();
    let mut v = Vec::new();
    for &m in &mods {
        v.push(Stroke::Key { vk: m, down: true, extended: is_extended(m) });
    }
    v.push(Stroke::Key { vk, down: true, extended: is_extended(vk) });
    v.push(Stroke::Key { vk, down: false, extended: is_extended(vk) });
    for &m in mods.iter().rev() {
        v.push(Stroke::Key { vk: m, down: false, extended: is_extended(m) });
    }
    v
}

/// Typed text as Unicode keystrokes (works with any keyboard layout).
pub fn plan_text(text: &str) -> Vec<Stroke> {
    let mut v = Vec::new();
    for unit in text.encode_utf16() {
        if unit == b'\n' as u16 || unit == b'\r' as u16 {
            v.push(Stroke::Key { vk: 0x0D, down: true, extended: false });
            v.push(Stroke::Key { vk: 0x0D, down: false, extended: false });
            continue;
        }
        v.push(Stroke::Unicode { unit, down: true });
        v.push(Stroke::Unicode { unit, down: false });
    }
    v
}

/// Apply one input event to this PC (Windows). Does nothing elsewhere.
pub fn inject(ev: &InputEvent) {
    #[cfg(windows)]
    win::inject(ev);
    #[cfg(not(windows))]
    let _ = ev;
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

    fn send(inputs: &[INPUT]) {
        if inputs.is_empty() {
            return;
        }
        unsafe {
            SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn mouse(dx: i32, dy: i32, data: i32, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as _, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        }
    }

    /// The hardware scancode of a virtual key on this PC's keyboard layout (0 = none).
    pub fn scancode(vk: u16) -> u16 {
        // SAFETY: plain numbers in, number out.
        unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 }
    }

    /// Keys go out as scancodes too (games and some programs read those, not the virtual key).
    fn key(s: Stroke) -> INPUT {
        let (vk, scan, flags) = match s {
            Stroke::Key { vk, down, extended } => {
                let scan = scancode(vk);
                (
                    vk,
                    scan,
                    (if down { 0 } else { KEYEVENTF_KEYUP })
                        | (if extended { KEYEVENTF_EXTENDEDKEY } else { 0 })
                        | (if scan != 0 { KEYEVENTF_SCANCODE } else { 0 }),
                )
            }
            Stroke::Unicode { unit, down } => (0, unit, KEYEVENTF_UNICODE | if down { 0 } else { KEYEVENTF_KEYUP }),
        };
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        }
    }

    pub fn inject(ev: &InputEvent) {
        match ev {
            InputEvent::Move { x, y } => {
                let dx = (x.clamp(0.0, 1.0) * 65535.0).round() as i32;
                let dy = (y.clamp(0.0, 1.0) * 65535.0).round() as i32;
                send(&[mouse(dx, dy, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]);
            }
            InputEvent::Button { button, down, ctrl, shift } => {
                let f = match (button, down) {
                    (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
                    (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
                    (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
                    (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
                    (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
                    (MouseButton::Back | MouseButton::Forward, true) => MOUSEEVENTF_XDOWN,
                    (MouseButton::Back | MouseButton::Forward, false) => MOUSEEVENTF_XUP,
                };
                // Which extra button: XBUTTON1 (Back) or XBUTTON2 (Forward).
                let data = match button {
                    MouseButton::Back => 1,
                    MouseButton::Forward => 2,
                    _ => 0,
                };
                // Modifiers are held only around the press, so none can stay stuck down.
                let mods: Vec<u16> = [(*ctrl && *down, super::VK_CONTROL), (*shift && *down, super::VK_SHIFT)]
                    .into_iter()
                    .filter(|(on, _)| *on)
                    .map(|(_, k)| k)
                    .collect();
                let mut v: Vec<INPUT> =
                    mods.iter().map(|&k| key(Stroke::Key { vk: k, down: true, extended: false })).collect();
                v.push(mouse(0, 0, data, f));
                v.extend(mods.iter().rev().map(|&k| key(Stroke::Key { vk: k, down: false, extended: false })));
                send(&v);
            }
            InputEvent::Wheel { dy, dx } => {
                let mut v = Vec::new();
                if dy.abs() > 0.01 {
                    v.push(mouse(0, 0, (dy * 120.0).round() as i32, MOUSEEVENTF_WHEEL));
                }
                if dx.abs() > 0.01 {
                    v.push(mouse(0, 0, (dx * 120.0).round() as i32, MOUSEEVENTF_HWHEEL));
                }
                send(&v);
            }
            InputEvent::Key { vk, ctrl, shift, alt, win } => {
                let v: Vec<INPUT> = plan_key(*vk, *ctrl, *shift, *alt, *win).into_iter().map(key).collect();
                send(&v);
            }
            InputEvent::Text { text } => {
                let v: Vec<INPUT> = plan_text(text).into_iter().map(key).collect();
                send(&v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_password() {
        let stored = hash_password("correct horse");
        assert!(verify_password("correct horse", &stored));
        assert!(!verify_password("Correct horse", &stored));
        assert!(!verify_password("", &stored));
        assert!(!verify_password("x", "garbage"));
        assert_ne!(hash_password("same"), hash_password("same"), "salted");
    }

    #[test]
    fn the_whole_picture_is_prepared_for_the_window_and_nothing_queues() {
        let mut c = Canvas::default();
        c.resize(4, 2);
        c.paste_rgb(0, 0, 4, 2, &[10; 4 * 2 * 3]);
        assert!(c.image.is_none(), "few small changes stay pieces: the window copies only those");
        c.dirty = vec![Rect { x: 0, y: 0, w: 1, h: 1 }; 49];
        c.prepare_whole();
        let img = c.image.as_ref().unwrap();
        assert_eq!((img.size, img.pixels.len()), ([4, 2], 8));
        assert_eq!(img.pixels[7], egui::Color32::from_rgb(10, 10, 10));
        // A picture changing again while the first still waits is written over it, not queued.
        c.paste_rgb(0, 0, 4, 2, &[20; 4 * 2 * 3]);
        c.dirty = vec![Rect { x: 0, y: 0, w: 1, h: 1 }; 49];
        let buffer = c.image.as_ref().unwrap().pixels.as_ptr();
        c.prepare_whole();
        let img = c.image.as_ref().unwrap();
        assert_eq!(img.pixels.as_ptr(), buffer, "the buffer is reused");
        assert_eq!(img.pixels[7], egui::Color32::from_rgb(20, 20, 20));
        // Video: every picture is a whole one.
        c.set_picture(4, 2, [30, 30, 30, 255].repeat(8));
        assert_eq!(c.image.as_ref().unwrap().pixels[0], egui::Color32::from_rgb(30, 30, 30));
    }

    #[test]
    fn shortcuts_press_modifiers_around_the_key() {
        let v = plan_key(0x43, true, false, false, false); // Ctrl+C
        assert_eq!(
            v,
            vec![
                Stroke::Key { vk: VK_CONTROL, down: true, extended: false },
                Stroke::Key { vk: 0x43, down: true, extended: false },
                Stroke::Key { vk: 0x43, down: false, extended: false },
                Stroke::Key { vk: VK_CONTROL, down: false, extended: false },
            ]
        );
        assert!(matches!(plan_key(0x25, false, false, false, false)[0], Stroke::Key { extended: true, .. }), "arrows are extended keys");
        let t = plan_text("è\n");
        assert_eq!(t.len(), 4);
        assert_eq!(t[0], Stroke::Unicode { unit: 'è' as u16, down: true });
        assert_eq!(t[2], Stroke::Key { vk: 0x0D, down: true, extended: false });
    }

    #[test]
    fn monitor_positions_map_to_the_desktop() {
        // Two monitors side by side: 1920x1080 at 0,0 and 2560x1440 at 1920,-200.
        let desktop = (0, -200, 4480, 1440);
        let (x, y) = to_desktop(0.5, 0.5, Some((1920, -200, 2560, 1440)), desktop);
        assert!((x - (1920.0 + 1280.0) / 4480.0).abs() < 1e-5 && (y - 0.5).abs() < 1e-5);
        let (x, y) = to_desktop(0.0, 1.0, Some((0, 0, 1920, 1080)), desktop);
        assert!(x.abs() < 1e-6 && (y - (1080.0 + 200.0) / 1440.0).abs() < 1e-5);
        assert_eq!(to_desktop(0.3, 0.7, None, desktop), (0.3, 0.7));
    }

    #[test]
    fn master_password_and_two_step_code() {
        let secret = crate::totp::new_secret();
        let b32 = crate::totp::base32_encode(&secret);
        let hash = hash_password("correct horse");
        let now = 1_700_000_000u64;
        let code = crate::totp::totp_at(&secret, now);
        // What a viewer sends, as the host reads it (also an old v1.0.x one without `codecs`).
        let sent = |pw: Option<&str>, code: Option<&str>| {
            let r = RemoteRequest { control: true, password: pw.map(Into::into), code: code.map(Into::into), v: STREAM_VERSION, codecs: vec!["h264".into()], clip: true, app: false };
            RemoteRequest::parse(&r.encode())
        };
        let old = |pw: &str, code: &str| {
            RemoteRequest::parse(&format!(r#"{{"control":true,"password":"{pw}","code":"{code}","v":2}}"#))
        };
        let refused = |a: Admission| matches!(a, Admission::Refuse { .. });
        // Password + current code: in. The code works only once.
        let ok = admit(&sent(Some("correct horse"), Some(&code)), false, &hash, &b32, now, None);
        assert!(matches!(ok, Admission::Allow { totp_step: Some(s) } if s == now / 30), "{ok:?}");
        assert!(refused(admit(&sent(Some("correct horse"), Some(&code)), false, &hash, &b32, now, Some(now / 30))), "replay");
        // The code as typed with a space, and from an old viewer.
        let spaced = format!("{} {}", &code[..3], &code[3..]);
        assert!(matches!(admit(&sent(Some("correct horse"), Some(&spaced)), false, &hash, &b32, now, None), Admission::Allow { .. }));
        assert!(matches!(admit(&old("correct horse", &code), false, &hash, &b32, now, None), Admission::Allow { .. }));
        // The code of the previous 30 s is still fine (clocks differ a little).
        let before = crate::totp::totp_at(&secret, now - 30);
        assert!(matches!(admit(&sent(Some("correct horse"), Some(&before)), false, &hash, &b32, now, None), Admission::Allow { .. }));
        // Wrong code, no code, wrong password, no password stored, locked.
        let wrong = if code == "000000" { "000001" } else { "000000" };
        assert!(matches!(admit(&sent(Some("correct horse"), Some(wrong)), false, &hash, &b32, now, None), Admission::Refuse { wrong: Some(_), .. }));
        assert!(matches!(admit(&sent(Some("correct horse"), None), false, &hash, &b32, now, None), Admission::Refuse { wrong: None, .. }));
        assert!(matches!(admit(&sent(Some("nope"), Some(&code)), false, &hash, &b32, now, None), Admission::Refuse { wrong: Some(_), .. }));
        assert!(refused(admit(&sent(Some("correct horse"), Some(&code)), false, "", &b32, now, None)));
        assert!(refused(admit(&sent(Some("correct horse"), Some(&code)), true, &hash, &b32, now, None)));
        // Two-step off: the password alone is enough (and a stray code is ignored). No password: ask the person.
        assert!(matches!(admit(&sent(Some("correct horse"), None), false, &hash, "", now, None), Admission::Allow { totp_step: None }));
        assert!(matches!(admit(&sent(Some("correct horse"), Some(&code)), false, &hash, "", now, None), Admission::Allow { totp_step: None }));
        assert_eq!(admit(&sent(None, None), false, &hash, &b32, now, None), Admission::Ask);
        assert_eq!(admit(&sent(Some(""), None), false, &hash, &b32, now, None), Admission::Ask);
    }

    #[test]
    fn presets_differ_only_in_compression() {
        let p: Vec<_> = (0..3).map(quality_preset).collect();
        assert!(p.iter().all(|&(w, fps, _)| w == MAX_WIDTH && fps == 60), "same size and speed: {p:?}");
        assert!(p[0].2 < p[1].2 && p[1].2 < p[2].2, "JPEG quality grows");
        assert!(video_kbps(0) < video_kbps(1) && video_kbps(1) < video_kbps(2), "video bit rate grows");
        let b: Vec<_> = (0..3).map(|l| pyro_budget(l, 1920, 1080)).collect();
        assert!(b[0] < b[1] && b[1] < b[2], "PyroWave bytes per picture grow: {b:?}");
        assert!((100_000..110_000).contains(&b[0]) && (200_000..215_000).contains(&b[1]) && (400_000..430_000).contains(&b[2]), "{b:?}");
        assert!(pyro_budget(0, 320, 200) >= 24_000, "small screens still get a usable budget");
    }

    #[test]
    fn data_saver_is_the_lightest_preset() {
        let (w, fps, q) = quality_preset(DATA_SAVER);
        assert_eq!((w, fps, q), (1920, 30, 50));
        assert_eq!(video_kbps(DATA_SAVER), 3_000);
        assert!(q < quality_preset(0).2 && video_kbps(DATA_SAVER) < video_kbps(0));
        // The viewer sends it as Balanced plus a flag (an older host reads only the level); a new host takes the flag.
        let sent = |level| {
            let saver = level == DATA_SAVER;
            serde_json::from_str::<Quality>(&serde_json::to_string(&Quality { level: if saver { 1 } else { level }, saver, fps: 30 }).unwrap()).unwrap()
        };
        assert_eq!(level_of(&sent(DATA_SAVER)), DATA_SAVER);
        assert_eq!(level_of(&sent(2)), 2);
        assert_eq!(level_of(&serde_json::from_str::<Quality>(r#"{"level":9}"#).unwrap()), 2, "an old viewer's message still reads");
        assert_eq!(serde_json::from_str::<Quality>(r#"{"level":0}"#).unwrap().fps, 0, "no limit said");
    }

    #[test]
    fn the_adaptive_rate_steps_down_in_a_queue_and_back_up_when_it_is_quiet() {
        let s = Duration::from_secs;
        // 15 Mbit/s preset, 1.5 Mbit/s lowest. A queue: ~15 % less, at most once a second.
        assert_eq!(adapt_rate(15_000, 15_000, 1_500, true, s(0), s(5)), 12_750);
        assert_eq!(adapt_rate(12_750, 15_000, 1_500, true, s(0), Duration::from_millis(900)), 12_750, "not twice within a second");
        assert_eq!(adapt_rate(12_750, 15_000, 1_500, true, s(0), s(1)), 10_837);
        // It never goes under the floor, however long the queue lasts.
        let mut rate = 15_000;
        for _ in 0..60 {
            rate = adapt_rate(rate, 15_000, 1_500, true, s(0), s(1));
        }
        assert_eq!(rate, 1_500);
        // Quiet for a short while: nothing. Quiet for long enough: ~15 % more, up to the preset and no further.
        assert_eq!(adapt_rate(5_000, 15_000, 1_500, false, s(3), s(9)), 5_000);
        assert_eq!(adapt_rate(5_000, 15_000, 1_500, false, s(4), s(9)), 5_750);
        for _ in 0..60 {
            rate = adapt_rate(rate, 15_000, 1_500, false, s(10), s(1));
        }
        assert_eq!(rate, 15_000);
        // Small numbers still move (the +1), and a new preset's own limits pull the rate in line.
        assert_eq!(adapt_rate(3, 100, 1, false, s(9), s(9)), 4);
        assert_eq!(adapt_rate(20_000, 8_000, 1_500, false, s(0), s(0)), 8_000);
        assert_eq!(adapt_rate(100, 3_000, 1_500, true, s(0), s(0)), 1_500);
        // What counts as a queue: a long wait for the viewer's acknowledgements, or a slow write to the network.
        let ms = Duration::from_millis;
        assert!(!is_congested(ms(20), 0));
        assert!(is_congested(ms(300), 0) && is_congested(ms(0), 3));
        assert!(!is_congested(ms(0), 2), "one or two slow pictures (a big key picture) are no sign of a slow network");
    }

    #[test]
    fn input_from_the_viewer_is_checked() {
        let key = |vk| InputEvent::Key { vk, ctrl: false, shift: false, alt: false, win: false };
        assert_eq!(sanitize(InputEvent::Move { x: 0.4, y: 0.6 }), Some(InputEvent::Move { x: 0.4, y: 0.6 }));
        assert_eq!(sanitize(InputEvent::Move { x: 2.0, y: -1.0 }), Some(InputEvent::Move { x: 1.0, y: 0.0 }));
        assert_eq!(sanitize(InputEvent::Move { x: f32::NAN, y: 0.5 }), None);
        assert_eq!(sanitize(InputEvent::Move { x: 0.5, y: f32::NEG_INFINITY }), None);
        assert_eq!(sanitize(InputEvent::Wheel { dy: -3.0, dx: 0.5 }), Some(InputEvent::Wheel { dy: -3.0, dx: 0.5 }));
        assert_eq!(sanitize(InputEvent::Wheel { dy: 5_000.0, dx: -5_000.0 }), Some(InputEvent::Wheel { dy: WHEEL_MAX, dx: -WHEEL_MAX }));
        assert_eq!(sanitize(InputEvent::Wheel { dy: f32::NAN, dx: 0.0 }), None);
        assert_eq!((sanitize(key(0)), sanitize(key(0x03)), sanitize(key(0xFF)), sanitize(key(0x1000))), (None, None, None, None));
        assert_eq!((sanitize(key(0x08)), sanitize(key(0x41)), sanitize(key(0xFE))), (Some(key(0x08)), Some(key(0x41)), Some(key(0xFE))));
        let text = InputEvent::Text { text: "è".into() };
        assert_eq!(sanitize(text.clone()), Some(text));
        let back = InputEvent::Button { button: MouseButton::Back, down: true, ctrl: false, shift: false };
        assert_eq!(sanitize(back.clone()), Some(back.clone()));
        assert_eq!(serde_json::from_str::<InputEvent>(&serde_json::to_string(&back).unwrap()).unwrap(), back);
    }

    #[test]
    fn extended_keys_are_marked() {
        for vk in [0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2D, 0x2E, 0xA3, 0xA5, 0x5B] {
            assert!(is_extended(vk), "{vk:#x}");
        }
        for vk in [0x41, 0x0D, 0x20, VK_CONTROL, VK_SHIFT, VK_MENU, 0xA2, 0xA4] {
            assert!(!is_extended(vk), "{vk:#x}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn keys_have_a_scancode_and_the_pc_is_kept_awake_only_while_it_runs() {
        assert_eq!(win::scancode(0x41), 0x1E, "the A key");
        assert_eq!(win::scancode(VK_CONTROL), 0x1D);
        assert_eq!(win::scancode(0x0D), 0x1C);
        use windows_sys::Win32::System::Power::*;
        // (SetThreadExecutionState gives back what was set before: this thread's own state.)
        let wanted = ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED;
        let awake = KeepAwake::new();
        assert_eq!(unsafe { SetThreadExecutionState(ES_CONTINUOUS | wanted) } & wanted, wanted, "kept awake while the guard lives");
        drop(awake);
        assert_eq!(unsafe { SetThreadExecutionState(ES_CONTINUOUS) } & wanted, 0, "given back when it is dropped");
    }

    #[test]
    fn the_codec_follows_the_viewer_when_the_host_can() {
        use CodecChoice::*;
        // Auto: the host's preference, PyroWave > H.264 > JPEG.
        assert_eq!(choose_codec(Auto, true, true), Codec::PyroWave);
        assert_eq!(choose_codec(Auto, false, true), Codec::H264);
        assert_eq!(choose_codec(Auto, false, false), Codec::Jpeg);
        // A choice the host can do is followed, one it can't falls back to Auto.
        assert_eq!(choose_codec(H264, true, true), Codec::H264);
        assert_eq!(choose_codec(PyroWave, true, true), Codec::PyroWave);
        assert_eq!(choose_codec(PyroWave, false, true), Codec::H264);
        assert_eq!(choose_codec(H264, true, false), Codec::PyroWave);
        assert_eq!(choose_codec(Jpeg, true, true), Codec::Jpeg);
        for c in [Auto, PyroWave, H264, Jpeg] {
            assert_eq!(CodecChoice::from_key(c.key()), c);
            assert_eq!(CodecChoice::from_u8(c as u8), c);
        }
        assert_eq!(CodecChoice::from_key("av1"), Auto, "unknown = Auto");
        assert_eq!(CodecChoice::from_u8(200), Auto);
    }

    #[test]
    fn encoder_names_are_shortened_for_the_toolbar() {
        assert_eq!(short_encoder("NVIDIA H.264 Encoder MFT", true), "NVENC");
        assert_eq!(short_encoder("Intel® Quick Sync Video H.264 Encoder MFT", true), "Quick Sync");
        assert_eq!(short_encoder("AMDh264Encoder", true), "AMF");
        assert_eq!(short_encoder("Some GPU Encoder", true), "hardware");
        assert_eq!(short_encoder("H264 Encoder MFT", false), "software");
    }

    #[test]
    fn older_messages_without_the_new_fields_still_parse() {
        // `E` from a host before PyroWave, `A` without the codec list.
        let e: CodecInfo = serde_json::from_str(r#"{"h264":true,"name":"X","hardware":true}"#).unwrap();
        assert!(e.h264 && !e.pyrowave);
        let a: Accepted = serde_json::from_str(r#"{"control":true,"screen_w":1,"screen_h":2}"#).unwrap();
        assert!(a.codecs.is_empty());
        // A host with no extra formats sends exactly what it sent before.
        let json =
            serde_json::to_string(&Accepted { control: true, screen_w: 1, screen_h: 2, monitors: Vec::new(), screen: -1, codecs: Vec::new(), audio: false, clip: false, apps: false })
                .unwrap();
        assert!(!json.contains("codecs") && !json.contains("audio") && !json.contains("clip") && !json.contains("apps"), "{json}");
        assert!(!a.audio && !a.clip, "an older host offers neither sound nor clipboard");
        assert!(!a.apps, "an older host can't share one program");
        let plain = RemoteRequest::default().encode();
        assert!(!plain.contains("clip") && !plain.contains("app"), "an older host gets the request it knew: {plain}");
    }

    #[test]
    fn clipboard_content_is_packed_and_checked() {
        let text = Clip::Text("tè\r\nxt".into());
        let (kind, data) = text.encode().unwrap();
        assert_eq!(Clip::decode(kind, &data), Some(text));
        let pic = Clip::Image { w: 2, h: 1, rgba: vec![1, 2, 3, 255, 4, 5, 6, 255] };
        let (kind, data) = pic.encode().unwrap();
        assert_eq!((kind, Clip::decode(kind, &data)), ("png", Some(pic)));
        // Too big, empty, not text, not a picture, a picture that unpacks to far too much.
        assert!(Clip::Text("x".repeat(CLIP_MAX_TEXT + 1)).encode().is_none());
        assert!(Clip::decode("text", &vec![b'x'; CLIP_MAX_TEXT + 1]).is_none());
        assert!(Clip::decode("text", b"").is_none() && Clip::decode("text", &[0xff, 0xfe]).is_none());
        assert!(Clip::decode("png", b"not a png").is_none() && Clip::decode("html", b"<b>").is_none());
        let huge = Clip::Image { w: 5100, h: 5100, rgba: vec![0; 5100 * 5100 * 4] };
        let (_, png) = huge.encode().unwrap();
        assert!(png.len() < CLIP_MAX_IMAGE && Clip::decode("png", &png).is_none(), "26 million pixels are refused");
    }

    #[test]
    fn requests_round_trip() {
        let r = RemoteRequest { control: true, password: Some("pw".into()), code: Some("123456".into()), v: STREAM_VERSION, codecs: vec!["h264".into()], clip: true, app: true };
        assert_eq!(RemoteRequest::parse(&r.encode()), r);
        assert_eq!(RemoteRequest::parse("nonsense"), RemoteRequest::default());
        let ev = InputEvent::Key { vk: 0x41, ctrl: true, shift: false, alt: false, win: false };
        let json = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<InputEvent>(&json).unwrap(), ev);
    }

    fn win(hwnd: u64, pid: u32, title: &str, rect: Area) -> WinInfo {
        WinInfo { hwnd, pid, title: title.into(), rect, shown: true, ..Default::default() }
    }

    #[test]
    fn only_a_programs_own_visible_windows_are_offered() {
        let own = 7;
        let mut tool = win(3, 20, "palette", (0, 0, 50, 50));
        tool.tool = true;
        let mut owned = win(4, 20, "dialog", (0, 0, 50, 50));
        owned.owner = 2;
        let mut hidden = win(5, 21, "cloaked", (0, 0, 50, 50));
        hidden.shown = false;
        let mut desktop = win(6, 22, "Program Manager", (0, 0, 1920, 1080));
        desktop.class = "Progman".into();
        let all = vec![
            win(1, 20, "Notepad", (10, 10, 800, 600)),
            win(2, 20, "  ", (0, 0, 100, 100)),
            tool,
            owned,
            hidden,
            desktop,
            win(8, own, "LAN Command Chat", (0, 0, 900, 700)),
            win(9, 30, "Nothing to see", (0, 0, 0, 0)),
            win(10, 31, "Calculator", (50, 50, 300, 400)),
        ];
        let got: Vec<u64> = app_candidates(&all, own).iter().map(|w| w.hwnd).collect();
        assert_eq!(got, vec![1, 10], "no tool windows, dialogs, hidden ones, untitled ones, Windows' desktop or this program");
    }

    #[test]
    fn only_the_shared_windows_dialogs_and_popups_belong_to_its_zone() {
        // (A window's rectangle starts at its own number, so the answer tells which windows it is.)
        let w = |hwnd: u64, pid: u32| WinInfo { hwnd, pid, shown: true, rect: (hwnd as i32, 0, 10, 10), ..Default::default() };
        let owned_by = |hwnd, pid, owner| WinInfo { owner, ..w(hwnd, pid) };
        let popup = |hwnd, pid| WinInfo { popup: true, ..w(hwnd, pid) };
        let classed = |hwnd, class: &str| WinInfo { class: class.into(), ..w(hwnd, 20) };
        let all = vec![
            w(1, 20),                                          // the shared window
            owned_by(2, 20, 1),                                // its dialog
            owned_by(3, 20, 2),                                // the dialog's own dialog
            popup(4, 20),                                      // a menu or a tooltip (by style)
            classed(5, "tooltips_class32"),                    // by class
            classed(6, "#32768"),
            w(7, 20),                                          // a second main window of the same program
            owned_by(8, 20, 7),                                // a dialog of that one
            popup(9, 21),                                      // another program's popup
            WinInfo { minimized: true, ..owned_by(10, 20, 1) }, // not on screen
            owned_by(11, 20, 12),                              // two windows that own each other
            owned_by(12, 20, 11),
        ];
        let seen = |hwnd, pid| zone_windows(&all, hwnd, pid).iter().map(|r| r.0).collect::<Vec<_>>();
        assert_eq!(seen(1, 20), vec![2, 3, 4, 5, 6], "dialogs (also of a dialog), popups, menus and tooltips; no second main window");
        assert_eq!(seen(7, 20), vec![4, 5, 6, 8], "the second window has its own dialog, and the popups are anybody's of that program");
        assert_eq!(seen(1, 99), Vec::<i32>::new(), "no windows of a program that has none");
    }

    #[test]
    fn the_zone_is_the_window_and_its_programs_menus_inside_the_desktop_with_even_sides() {
        let desktop = (0, 0, 1920, 1080);
        let main = (100, 100, 801, 601); // odd sides: video wants even
        assert_eq!(app_zone(main, &[], desktop), Some((100, 100, 800, 600)));
        // A menu hanging out of the bottom edge and a tooltip a few pixels beside it join the zone; a window far away doesn't.
        let menu = (150, 650, 200, 300);
        assert_eq!(app_zone(main, &[menu], desktop), Some((100, 100, 800, 850)));
        assert_eq!(app_zone(main, &[(906, 120, 100, 100)], desktop), Some((100, 100, 906, 600)));
        assert_eq!(app_zone(main, &[(1500, 900, 100, 100), (0, 0, 0, 0)], desktop), Some((100, 100, 800, 600)));
        // Cut at the desktop's edge; nothing on the desktop = nothing to share.
        assert_eq!(app_zone((-100, -50, 400, 300), &[], desktop), Some((0, 0, 300, 250)));
        assert_eq!(app_zone((2000, 0, 400, 300), &[], desktop), None);
        assert_eq!(app_zone((10, 10, 1, 1), &[], desktop), None);
        assert_eq!(app_zone(main, &[], (0, 0, 0, 0)), None, "no desktop known");
    }

    #[test]
    fn positions_in_the_window_picture_become_desktop_positions_and_stay_in_the_zone() {
        let desktop = (0, 0, 1920, 1080);
        let zone = (100, 200, 400, 300);
        let (x, y) = to_desktop(0.5, 0.5, Some(zone), desktop);
        assert!((x - 300.0 / 1920.0).abs() < 1e-6 && (y - 350.0 / 1080.0).abs() < 1e-6, "{x} {y}");
        // A position outside the picture is brought to its edge first, so it can't reach anything else on the desktop.
        let Some(InputEvent::Move { x, y }) = sanitize(InputEvent::Move { x: 3.0, y: -2.0 }) else { panic!() };
        let (x, y) = to_desktop(x, y, Some(zone), desktop);
        assert!((x - 500.0 / 1920.0).abs() < 1e-6 && (y - 200.0 / 1080.0).abs() < 1e-6, "{x} {y}");
    }

    #[test]
    fn a_resize_asked_by_the_viewer_stays_between_a_small_window_and_the_desktop() {
        assert_eq!(resize_target(800, 600, (0, 0, 1920, 1080)), (800, 600));
        assert_eq!(resize_target(10, 99_999, (0, 0, 1920, 1080)), (MIN_SIDE, 1080));
        assert_eq!(resize_target(5_000, 5, (0, -200, 4480, 1440)), (4480, MIN_SIDE));
        assert_eq!(resize_target(800, 600, (0, 0, 0, 0)), (800, 600), "no desktop known");
    }

    #[test]
    fn the_window_list_carries_its_icons_and_a_bad_one_is_refused() {
        let item = |hwnd, icon_len| AppItem { hwnd, pid: 1, title: "t".repeat(300), exe: "a.exe".into(), w: 1, h: 2, min: false, icon_len };
        let json = serde_json::to_vec(&AppList { apps: vec![item(1, 3), item(2, 0), item(3, 2)] }).unwrap();
        let got = parse_apps(&json, &[1, 2, 3, 9, 9]).unwrap();
        let seen: Vec<_> = got.iter().map(|(i, icon)| (i.hwnd, icon.clone())).collect();
        assert_eq!(seen, vec![(1, Some(vec![1, 2, 3])), (2, None), (3, Some(vec![9, 9]))]);
        assert_eq!(got[0].0.title.chars().count(), 200, "long titles are cut");
        assert!(parse_apps(&json, &[1, 2, 3]).is_none(), "the icons don't add up");
        let big = serde_json::to_vec(&AppList { apps: vec![item(1, APP_ICON_MAX as u32 + 1)] }).unwrap();
        assert!(parse_apps(&big, &vec![0; APP_ICON_MAX + 1]).is_none(), "an icon that big is refused");
        assert!(parse_apps(b"nonsense", &[]).is_none());
    }
}
