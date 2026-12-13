//! The icon in the notification area (system tray), on Windows.
//!
//! Closing the window keeps LAN Command Chat running there: messages, notifications and screen
//! sharing go on. A click on the icon opens the window again; its menu (right-click) has **Open**
//! and **Quit**. The icon has its own thread and a hidden window that receives the clicks.
//!
//! Only one copy runs per user: a second start finds the first through that hidden window, asks it
//! to show itself and quits (see [`signal_running_copy`]). On other systems this does nothing.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

type Waker = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Shared {
    open: AtomicBool,
    quit: AtomicBool,
    hwnd: AtomicIsize,
    tooltip: Mutex<String>,
    waker: Mutex<Option<Waker>>,
    /// A balloon message to show (title, text).
    balloon: Mutex<Option<(String, String)>>,
    /// Being removed (also before its window exists).
    gone: AtomicBool,
}

impl Shared {
    fn wake(&self) {
        if let Some(w) = self.waker.lock().unwrap().as_ref() {
            w();
        }
    }
}

pub struct Tray {
    shared: Arc<Shared>,
}

impl Tray {
    /// Put the icon in the notification area. `waker` is called after a click, so the app reacts
    /// even while its window is hidden.
    pub fn show(tooltip: &str, waker: impl Fn() + Send + Sync + 'static) -> Tray {
        let shared = Arc::new(Shared::default());
        *shared.tooltip.lock().unwrap() = tooltip.to_string();
        *shared.waker.lock().unwrap() = Some(Box::new(waker));
        #[cfg(windows)]
        {
            let s = shared.clone();
            let _ = std::thread::Builder::new().name("lancc-tray".into()).spawn(move || win::run(s));
        }
        Tray { shared }
    }

    /// "Open" was chosen (or the icon clicked, or the program started again) since the last call.
    pub fn take_open(&self) -> bool {
        self.shared.open.swap(false, Ordering::SeqCst)
    }

    /// "Quit" was chosen since the last call.
    pub fn take_quit(&self) -> bool {
        self.shared.quit.swap(false, Ordering::SeqCst)
    }

    /// A short message next to the icon (Windows shows it like a notification).
    pub fn balloon(&self, title: &str, text: &str) {
        *self.shared.balloon.lock().unwrap() = Some((title.to_string(), text.to_string()));
        #[cfg(windows)]
        win::post(&self.shared, win::WM_BALLOON);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.shared.gone.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            // Removed right away (not left behind if the program ends just after).
            win::remove_icon(&self.shared);
            win::post(&self.shared, win::WM_QUIT_TRAY);
        }
    }
}

/// Is LAN Command Chat already running for this user? Then it's asked to show its window, and
/// true is returned (this copy should just quit). Otherwise this copy is now "the running one".
pub fn signal_running_copy() -> bool {
    #[cfg(windows)]
    {
        win::signal_running_copy()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Is another copy still running? Only looks: it doesn't ask it to come forward.
pub fn copy_running() -> bool {
    #[cfg(windows)]
    {
        win::copy_running()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::Threading::{CreateMutexW, OpenMutexW};
    use windows_sys::Win32::UI::Shell::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub const WM_TRAY: u32 = WM_APP + 1;
    /// Sent by a second start of the program.
    pub const WM_OPEN_REQUEST: u32 = WM_APP + 2;
    pub const WM_BALLOON: u32 = WM_APP + 3;
    pub const WM_QUIT_TRAY: u32 = WM_APP + 4;
    const CLASS: &str = "LANCommandChatTray";
    const MUTEX: &str = "Local\\LANCommandChat.Running";
    const ID_OPEN: usize = 1;
    const ID_QUIT: usize = 2;

    /// "TaskbarCreated": Explorer restarted, the icon must be added again.
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

    #[allow(dead_code)]
    mod icon {
        use std::path::Path;
        include!("../build_icon.rs");
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn copy_into(dst: &mut [u16], s: &str) {
        let n = dst.len() - 1;
        for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n).chain(std::iter::repeat(0))) {
            *d = c;
        }
        dst[n] = 0;
    }

    pub fn post(shared: &Shared, msg: u32) {
        let h = shared.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe { PostMessageW(h as HWND, msg, 0, 0) };
        }
    }

    pub fn signal_running_copy() -> bool {
        signal_named(MUTEX, CLASS)
    }

    pub fn copy_running() -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        unsafe {
            let name = wide(MUTEX);
            let m = OpenMutexW(SYNCHRONIZE, 0, name.as_ptr());
            if m.is_null() {
                return false;
            }
            CloseHandle(m);
            true
        }
    }

    pub(super) fn signal_named(mutex: &str, class: &str) -> bool {
        unsafe {
            let name = wide(mutex);
            let m = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if m.is_null() {
                return false;
            }
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return false; // the handle stays open for as long as this copy runs
            }
            CloseHandle(m);
            // Ask the running copy to come forward (it may allow itself to take the focus).
            let class = wide(class);
            let other = FindWindowW(class.as_ptr(), std::ptr::null());
            if !other.is_null() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(other, &mut pid);
                if pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
                PostMessageW(other, WM_OPEN_REQUEST, 0, 0);
            }
            true
        }
    }

    /// The program's icon at the size Windows uses in the notification area.
    fn make_icon() -> HICON {
        unsafe {
            let n = GetSystemMetrics(SM_CXSMICON).clamp(16, 64) as u32;
            let px = icon::draw(n);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = n as i32;
            bmi.bmiHeader.biHeight = -(n as i32); // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dc = GetDC(std::ptr::null_mut());
            let color = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            ReleaseDC(std::ptr::null_mut(), dc);
            if color.is_null() || bits.is_null() {
                return LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            }
            let out = std::slice::from_raw_parts_mut(bits as *mut u8, (n * n * 4) as usize);
            for (i, [r, g, b, a]) in px.iter().copied().enumerate() {
                out[i * 4..i * 4 + 4].copy_from_slice(&[b, g, r, a]);
            }
            // The mask is unused with 32-bit colours, but must exist (all zeros = opaque per alpha).
            let row = n.div_ceil(16) * 2;
            let zeros = vec![0u8; (row * n) as usize];
            let mask = CreateBitmap(n as i32, n as i32, 1, 1, zeros.as_ptr() as *const _);
            let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info);
            DeleteObject(color as HGDIOBJ);
            DeleteObject(mask as HGDIOBJ);
            if icon.is_null() { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) } else { icon }
        }
    }

    fn data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid
    }

    fn add_icon(hwnd: HWND, shared: &Shared, icon: HICON) {
        let mut nid = data(hwnd);
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon;
        copy_into(&mut nid.szTip, &shared.tooltip.lock().map(|t| t.clone()).unwrap_or_default());
        unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
    }

    pub fn remove_icon(shared: &Shared) {
        let h = shared.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            let nid = data(h as HWND);
            unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        }
    }

    fn show_balloon(hwnd: HWND, shared: &Shared) {
        let Some((title, text)) = shared.balloon.lock().unwrap().take() else { return };
        let mut nid = data(hwnd);
        nid.uFlags = NIF_INFO;
        copy_into(&mut nid.szInfoTitle, &title);
        copy_into(&mut nid.szInfo, &text);
        nid.dwInfoFlags = NIIF_INFO;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    fn open(shared: &Shared) {
        shared.open.store(true, Ordering::SeqCst);
        shared.wake();
    }

    fn menu(hwnd: HWND, shared: &Shared) {
        unsafe {
            let m = CreatePopupMenu();
            if m.is_null() {
                return;
            }
            let (o, q) = (wide("Open LAN Command Chat"), wide("Quit LAN Command Chat"));
            AppendMenuW(m, MF_STRING, ID_OPEN, o.as_ptr());
            AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(m, MF_STRING, ID_QUIT, q.as_ptr());
            SetMenuDefaultItem(m, ID_OPEN as u32, 0);
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            // Needed so the menu closes when clicking elsewhere.
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(m);
            match cmd as usize {
                ID_OPEN => open(shared),
                ID_QUIT => {
                    shared.quit.store(true, Ordering::SeqCst);
                    shared.wake();
                }
                _ => {}
            }
        }
    }

    unsafe fn shared_of(hwnd: HWND) -> Option<&'static Shared> {
        let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Shared;
        if p.is_null() { None } else { Some(unsafe { &*p }) }
    }

    unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            let Some(shared) = shared_of(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
            match msg {
                WM_TRAY => {
                    match (lp & 0xFFFF) as u32 {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => open(shared),
                        WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd, shared),
                        _ => {}
                    }
                    0
                }
                WM_OPEN_REQUEST => {
                    open(shared);
                    0
                }
                // The menu's commands also as messages (used by tests).
                WM_COMMAND => {
                    match wp & 0xFFFF {
                        ID_OPEN => open(shared),
                        ID_QUIT => {
                            shared.quit.store(true, Ordering::SeqCst);
                            shared.wake();
                        }
                        _ => {}
                    }
                    0
                }
                WM_BALLOON => {
                    show_balloon(hwnd, shared);
                    0
                }
                WM_QUIT_TRAY => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    remove_icon(shared);
                    PostQuitMessage(0);
                    0
                }
                m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
                    add_icon(hwnd, shared, make_icon());
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    pub fn run(shared: Arc<Shared>) {
        unsafe {
            let class = wide(CLASS);
            let mut wc: WNDCLASSEXW = std::mem::zeroed();
            wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            wc.lpfnWndProc = Some(proc_);
            wc.lpszClassName = class.as_ptr();
            RegisterClassExW(&wc);
            let tc = wide("TaskbarCreated");
            TASKBAR_CREATED.store(RegisterWindowMessageW(tc.as_ptr()), Ordering::Relaxed);
            // A hidden top-level window (never shown): it receives the icon's clicks.
            let title = wide("LAN Command Chat tray");
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            // The window procedure reads the shared state through this pointer; `shared` lives
            // until this function returns, after the window is destroyed.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Arc::as_ptr(&shared) as isize);
            shared.hwnd.store(hwnd as isize, Ordering::SeqCst);
            if shared.gone.load(Ordering::SeqCst) {
                DestroyWindow(hwnd);
            } else {
                let icon = make_icon();
                add_icon(hwnd, &shared, icon);
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            shared.hwnd.store(0, Ordering::SeqCst);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn the_second_start_finds_the_first() {
        // Names of its own, so a real running copy is never disturbed.
        let mutex = format!("Local\\LANCommandChat.Test.{}", std::process::id());
        assert!(!super::win::signal_named(&mutex, "LANCommandChatTrayTest"), "first: nobody else");
        assert!(super::win::signal_named(&mutex, "LANCommandChatTrayTest"), "second: the first is running");
    }
}
