//! The red "your screen is shared" bar on the shared PC: a small native Windows window that stays
//! on top of everything. It has its own thread and draws itself with GDI, so it's always visible and
//! responsive, even when the app's window is minimized, hidden or busy. It can be dragged; closing
//! it (Alt+F4) counts as "Stop sharing". On other systems it does nothing.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Shared {
    text: Mutex<String>,
    /// Mouse and keyboard are allowed (the toggle then says "Pause control").
    control: AtomicBool,
    toggle_clicked: AtomicBool,
    stop_clicked: AtomicBool,
    /// The "Allow admin windows" button: 0 hidden, 1 shown, 2 "Asking Windows…".
    admin: AtomicU8,
    admin_clicked: AtomicBool,
    hwnd: AtomicIsize,
    /// The bar is being closed (also before its window exists).
    quit: AtomicBool,
}

pub struct HostBar {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HostBar {
    /// Open the bar (top centre of the main monitor).
    pub fn show() -> HostBar {
        let shared = Arc::new(Shared::default());
        #[cfg(windows)]
        let thread = {
            let s = shared.clone();
            std::thread::Builder::new().name("lancc-host-bar".into()).spawn(move || win::run(s)).ok()
        };
        #[cfg(not(windows))]
        let thread = None;
        HostBar { shared, thread }
    }

    /// New text / state; the bar redraws itself. `admin`: the "Allow admin windows" button
    /// (0 hidden, 1 shown, 2 waiting for the Windows prompt).
    pub fn update(&self, text: &str, control: bool, admin: u8) {
        let changed = {
            let mut t = self.shared.text.lock().unwrap();
            let changed = *t != text
                || self.shared.control.load(Ordering::Relaxed) != control
                || self.shared.admin.load(Ordering::Relaxed) != admin;
            if *t != text {
                *t = text.to_string();
            }
            changed
        };
        self.shared.control.store(control, Ordering::Relaxed);
        self.shared.admin.store(admin, Ordering::Relaxed);
        #[cfg(windows)]
        if changed {
            win::post(&self.shared, win::WM_REDRAW);
        }
        #[cfg(not(windows))]
        let _ = changed;
    }

    /// What was clicked since the last call: (pause/allow control, stop sharing, allow admin windows).
    pub fn take_clicks(&self) -> (bool, bool, bool) {
        (
            self.shared.toggle_clicked.swap(false, Ordering::Relaxed),
            self.shared.stop_clicked.swap(false, Ordering::Relaxed),
            self.shared.admin_clicked.swap(false, Ordering::Relaxed),
        )
    }
}

impl Drop for HostBar {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        win::post(&self.shared, win::WM_QUIT_BAR);
        // Don't wait for it: the bar's thread ends by itself, and the app must never hang here.
        drop(self.thread.take());
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub const WM_REDRAW: u32 = WM_APP + 1;
    pub const WM_QUIT_BAR: u32 = WM_APP + 2;

    const RED: u32 = 0x001E_1EC8; // COLORREF is 0x00BBGGRR: rgb(200, 30, 30)
    const DARK_RED: u32 = 0x0015_159B;
    const WHITE: u32 = 0x00FF_FFFF;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn post(shared: &Shared, msg: u32) {
        let h = shared.hwnd.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                PostMessageW(h as HWND, msg, 0, 0);
            }
        }
    }

    /// Layout in window pixels: (admin button, toggle button, stop button). The admin button is
    /// empty while hidden.
    fn buttons(w: i32, h: i32, scale: f32, admin: bool) -> (RECT, RECT, RECT) {
        let px = |v: f32| (v * scale).round() as i32;
        let pad = px(6.0);
        let stop = RECT { left: w - px(150.0) - pad, top: pad, right: w - pad, bottom: h - pad };
        let toggle = RECT { left: stop.left - px(130.0) - px(8.0), top: pad, right: stop.left - px(8.0), bottom: h - pad };
        let admin = if admin {
            RECT { left: toggle.left - px(170.0) - px(8.0), top: pad, right: toggle.left - px(8.0), bottom: h - pad }
        } else {
            RECT { left: toggle.left, top: pad, right: toggle.left, bottom: pad }
        };
        (admin, toggle, stop)
    }

    fn inside(r: &RECT, x: i32, y: i32) -> bool {
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    }

    fn scale_of(hwnd: HWND) -> f32 {
        let dpi = crate::platform::dpi_for_window(hwnd);
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    unsafe fn shared_of(hwnd: HWND) -> Option<&'static Shared> {
        let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Shared;
        if p.is_null() { None } else { Some(unsafe { &*p }) }
    }

    unsafe fn paint(hwnd: HWND, shared: &Shared) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let (w, h) = (rc.right, rc.bottom);
            // Draw off-screen, then copy (no flicker).
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, w, h);
            let old_bmp = SelectObject(mem, bmp as HGDIOBJ);
            let scale = scale_of(hwnd);
            let red = CreateSolidBrush(RED);
            FillRect(mem, &rc, red);
            let face = wide("Segoe UI");
            let font = CreateFontW(-(15.0 * scale) as i32, 0, 0, 0, 600, 0, 0, 0, 0, 0, 0, CLEARTYPE_QUALITY as u32, 0, face.as_ptr());
            let old_font = SelectObject(mem, font as HGDIOBJ);
            SetBkMode(mem, TRANSPARENT as i32);
            let admin_state = shared.admin.load(Ordering::Relaxed);
            let (admin, toggle, stop) = buttons(w, h, scale, admin_state != 0);
            // Text on the left
            let text = shared.text.lock().map(|t| t.clone()).unwrap_or_default();
            let mut t = wide(&text);
            let mut tr = RECT { left: (12.0 * scale) as i32, top: 0, right: admin.left - (8.0 * scale) as i32, bottom: h };
            SetTextColor(mem, WHITE);
            DrawTextW(mem, t.as_mut_ptr(), -1, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
            // "Pause control" / "Allow control": darker red with a white outline
            let r6 = (6.0 * scale) as i32;
            let dark = CreateSolidBrush(DARK_RED);
            let white_pen = CreatePen(PS_SOLID, 1, WHITE);
            let old_pen = SelectObject(mem, white_pen as HGDIOBJ);
            let old_brush = SelectObject(mem, dark as HGDIOBJ);
            RoundRect(mem, toggle.left, toggle.top, toggle.right, toggle.bottom, r6, r6);
            let label = if shared.control.load(Ordering::Relaxed) { "Pause control" } else { "Allow control" };
            let mut l = wide(label);
            let mut lr = toggle;
            DrawTextW(mem, l.as_mut_ptr(), -1, &mut lr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            // "Allow admin windows": only while an administrator window blocks remote control.
            if admin_state != 0 {
                RoundRect(mem, admin.left, admin.top, admin.right, admin.bottom, r6, r6);
                let mut a = wide(if admin_state == 2 { "Asking Windows…" } else { "Allow admin windows" });
                let mut ar = admin;
                DrawTextW(mem, a.as_mut_ptr(), -1, &mut ar, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
            // "Stop sharing": white with red text
            let white = CreateSolidBrush(WHITE);
            SelectObject(mem, white as HGDIOBJ);
            RoundRect(mem, stop.left, stop.top, stop.right, stop.bottom, r6, r6);
            SetTextColor(mem, RED);
            let mut s = wide("■  Stop sharing");
            let mut sr = stop;
            DrawTextW(mem, s.as_mut_ptr(), -1, &mut sr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            BitBlt(dc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old_brush);
            SelectObject(mem, old_pen);
            SelectObject(mem, old_font);
            SelectObject(mem, old_bmp);
            for o in [red as HGDIOBJ, dark as HGDIOBJ, white as HGDIOBJ, white_pen as HGDIOBJ, font as HGDIOBJ, bmp as HGDIOBJ] {
                DeleteObject(o);
            }
            DeleteDC(mem);
            EndPaint(hwnd, &ps);
        }
    }

    unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            let Some(shared) = shared_of(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
            let local = |lp: LPARAM| ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            match msg {
                WM_PAINT => {
                    paint(hwnd, shared);
                    0
                }
                WM_ERASEBKGND => 1,
                WM_REDRAW => {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    0
                }
                WM_QUIT_BAR => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                // Alt+F4 or the taskbar: closing the bar stops sharing (the app then removes it).
                WM_CLOSE => {
                    shared.stop_clicked.store(true, Ordering::Relaxed);
                    0
                }
                // Drag the bar anywhere except on its buttons.
                WM_NCHITTEST => {
                    let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
                    ScreenToClient(hwnd, &mut p);
                    let mut rc: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc);
                    let (admin, toggle, stop) = buttons(rc.right, rc.bottom, scale_of(hwnd), shared.admin.load(Ordering::Relaxed) != 0);
                    if inside(&toggle, p.x, p.y) || inside(&stop, p.x, p.y) || inside(&admin, p.x, p.y) {
                        HTCLIENT as LRESULT
                    } else {
                        HTCAPTION as LRESULT
                    }
                }
                WM_NCLBUTTONDBLCLK => 0,
                WM_SETCURSOR => {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    1
                }
                WM_LBUTTONUP => {
                    let (x, y) = local(lp);
                    let mut rc: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc);
                    let admin_state = shared.admin.load(Ordering::Relaxed);
                    let (admin, toggle, stop) = buttons(rc.right, rc.bottom, scale_of(hwnd), admin_state != 0);
                    if inside(&stop, x, y) {
                        shared.stop_clicked.store(true, Ordering::Relaxed);
                    } else if inside(&toggle, x, y) {
                        shared.toggle_clicked.store(true, Ordering::Relaxed);
                    } else if admin_state == 1 && inside(&admin, x, y) {
                        shared.admin_clicked.store(true, Ordering::Relaxed);
                    }
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    pub fn run(shared: Arc<Shared>) {
        unsafe {
            let class = wide("LANCommandChatHostBar");
            let mut wc: WNDCLASSEXW = std::mem::zeroed();
            wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            wc.lpfnWndProc = Some(proc_);
            wc.lpszClassName = class.as_ptr();
            wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
            RegisterClassExW(&wc); // a second registration fails harmlessly
            let scale = crate::platform::dpi_for_system().max(96) as f32 / 96.0;
            let (w, h) = ((760.0 * scale) as i32, (40.0 * scale) as i32);
            let x = ((GetSystemMetrics(SM_CXSCREEN) - w) / 2).max(0);
            let title = wide("LAN Command Chat: your screen is shared");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                0,
                w,
                h,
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
            if shared.quit.load(Ordering::SeqCst) {
                DestroyWindow(hwnd); // closed while it was being made
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            shared.hwnd.store(0, Ordering::Relaxed);
        }
    }
}
