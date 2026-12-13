//! Windows helpers: screen capture, launch at startup, opening files/settings,
//! running a fix with administrator permission, and hidden helper processes.

use std::path::Path;
use std::process::Command;

use anyhow::{Result, anyhow};
use image::RgbaImage;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// A command that runs without flashing a console window.
pub fn hidden_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Open a file, folder or `ms-settings:` page with its default handler.
pub fn shell_open(target: &str) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let op = wide("open");
        let t = wide(target);
        ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), t.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
}

/// Show a file selected in Explorer.
pub fn reveal_in_explorer(path: &Path) {
    #[cfg(windows)]
    {
        let _ = Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = path.parent() {
            shell_open(&p.to_string_lossy());
        }
    }
}

/// Run a program with administrator permission (Windows shows its own prompt).
/// Returns once the prompt was accepted and the program started.
pub fn run_elevated(program: &str, args: &str) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
        let op = wide("runas");
        let p = wide(program);
        let a = wide(args);
        let r = ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), p.as_ptr(), a.as_ptr(), std::ptr::null(), SW_HIDE);
        if (r as isize) <= 32 {
            return Err(anyhow!("permission was not granted"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (program, args);
        Err(anyhow!("only available on Windows"))
    }
}

/// Is LAN Command Chat registered to start with Windows?
pub fn launch_at_startup_enabled() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
        let key = wide(RUN_KEY);
        let name = wide(crate::APP_NAME);
        let mut size: u32 = 0;
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        );
        r == 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Add or remove the "start with Windows" entry for the current user (no admin needed).
pub fn set_launch_at_startup(enable: bool, exe: &Path) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
            RegSetValueExW,
        };
        let key_path = wide(RUN_KEY);
        let name = wide(crate::APP_NAME);
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key_path.as_ptr(), 0, KEY_SET_VALUE, &mut key) != 0 {
            return Err(anyhow!("couldn't open the startup list"));
        }
        let r = if enable {
            let value = wide(&format!("\"{}\" --minimized", exe.display()));
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr() as *const u8,
                (value.len() * 2) as u32,
            )
        } else {
            let r = RegDeleteValueW(key, name.as_ptr());
            if r == 2 { 0 } else { r } // not found is fine
        };
        RegCloseKey(key);
        if r != 0 {
            return Err(anyhow!("couldn't update the startup list (code {r})"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (enable, exe);
        Err(anyhow!("only available on Windows"))
    }
}

/// Capture every monitor (the whole virtual desktop) as an RGBA image.
pub fn capture_screen() -> Result<RgbaImage> {
    capture(false)
}

/// Like [`capture_screen`], with the mouse pointer drawn in (for remote sharing).
pub fn capture_screen_with_cursor() -> Result<RgbaImage> {
    capture(true)
}

/// Size of the whole virtual desktop in pixels (all monitors).
pub fn screen_size() -> (u32, u32) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN};
        (GetSystemMetrics(SM_CXVIRTUALSCREEN).max(0) as u32, GetSystemMetrics(SM_CYVIRTUALSCREEN).max(0) as u32)
    }
    #[cfg(not(windows))]
    {
        (0, 0)
    }
}

#[cfg(windows)]
unsafe fn draw_cursor(dc: windows_sys::Win32::Graphics::Gdi::HDC, origin_x: i32, origin_y: i32) {
    use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, ICONINFO,
    };
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() {
            return;
        }
        let mut ii: ICONINFO = std::mem::zeroed();
        let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
            if !ii.hbmMask.is_null() {
                DeleteObject(ii.hbmMask as HGDIOBJ);
            }
            if !ii.hbmColor.is_null() {
                DeleteObject(ii.hbmColor as HGDIOBJ);
            }
            (ii.xHotspot as i32, ii.yHotspot as i32)
        } else {
            (0, 0)
        };
        DrawIconEx(
            dc,
            ci.ptScreenPos.x - origin_x - hx,
            ci.ptScreenPos.y - origin_y - hy,
            ci.hCursor,
            0,
            0,
            0,
            std::ptr::null_mut(),
            DI_NORMAL,
        );
    }
}

#[allow(unused_variables)]
fn capture(with_cursor: bool) -> Result<RgbaImage> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        };
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if w <= 0 || h <= 0 {
            return Err(anyhow!("no screen to capture"));
        }
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return Err(anyhow!("screen not available"));
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp as HGDIOBJ);
        let ok = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
        if with_cursor && ok != 0 {
            draw_cursor(mem, x, y);
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h; // top-down
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(mem, bmp, 0, h as u32, buf.as_mut_ptr() as *mut _, &mut info, DIB_RGB_COLORS);
        SelectObject(mem, old);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        if ok == 0 || lines == 0 {
            return Err(anyhow!("screen capture failed"));
        }
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2); // BGRA -> RGBA
            px[3] = 255;
        }
        RgbaImage::from_raw(w as u32, h as u32, buf).ok_or_else(|| anyhow!("bad capture size"))
    }
    #[cfg(not(windows))]
    {
        Err(anyhow!("screen capture is only available on Windows"))
    }
}

/// One monitor, in virtual-desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

/// The whole virtual desktop (all monitors): (x, y, width, height).
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        };
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
    #[cfg(not(windows))]
    {
        (0, 0, 0, 0)
    }
}

/// The monitors of this PC, the main one first.
pub fn monitors() -> Vec<Monitor> {
    #[allow(unused_mut)]
    let mut v: Vec<Monitor> = Vec::new();
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{LPARAM, RECT};
        use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> windows_sys::core::BOOL {
            unsafe {
                let v = &mut *(data as *mut Vec<Monitor>);
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(m, &mut info) != 0 {
                    let r = info.rcMonitor;
                    v.push(Monitor { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, primary: info.dwFlags & 1 != 0 });
                }
            }
            1
        }
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each), &mut v as *mut Vec<Monitor> as LPARAM);
    }
    v.sort_by_key(|m| (!m.primary, m.x, m.y));
    v
}

/// The usable part of the monitor that holds the pixel (x, y), without the taskbar:
/// (x, y, width, height) in pixels. None when it can't be told (not Windows).
#[allow(unused_variables)]
pub fn work_area_at(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut info) != 0 {
            let r = info.rcWork;
            return Some((r.left, r.top, r.right - r.left, r.bottom - r.top));
        }
    }
    None
}

/// Where the mouse is inside this program's main window, in client pixels (x, y), read straight
/// from Windows. While files are dragged in from Explorer the window gets no mouse events, so
/// the pointer egui knows is out of date. None when it can't be read (or not Windows).
pub fn cursor_in_window() -> Option<(i32, i32)> {
    #[cfg(not(windows))]
    return None;
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
        use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GW_OWNER, GetCursorPos, GetWindow, IsWindowVisible};
        // The first visible top-level window of the UI thread is the main window (the tray icon
        // and the red sharing bar live on other threads).
        unsafe extern "system" fn first(h: HWND, data: LPARAM) -> windows_sys::core::BOOL {
            unsafe {
                if IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() {
                    *(data as *mut HWND) = h;
                    return 0;
                }
            }
            1
        }
        let mut hwnd: HWND = std::ptr::null_mut();
        EnumThreadWindows(GetCurrentThreadId(), Some(first), &mut hwnd as *mut HWND as LPARAM);
        let mut pt = POINT { x: 0, y: 0 };
        if hwnd.is_null() || GetCursorPos(&mut pt) == 0 || ScreenToClient(hwnd, &mut pt) == 0 {
            return None;
        }
        Some((pt.x, pt.y))
    }
}

/// Fast repeated screen captures for remote sharing. It keeps its Windows drawing buffers between
/// frames, draws the mouse pointer in, scales the picture on all processor cores, and hands out
/// the pixels as BGRA without converting them.
pub struct ScreenGrabber {
    #[cfg(windows)]
    full: Option<grab::Dib>,
    #[cfg(windows)]
    small: Option<grab::Dib>,
    /// Fast path: the graphics card hands over a monitor's picture only when it changed.
    #[cfg(windows)]
    dxgi: Option<dxgi::Dupl>,
    /// After DXGI failed (secure desktop, driver…): don't retry before this.
    #[cfg(windows)]
    dxgi_retry: Option<std::time::Instant>,
    /// The scaled picture without the pointer (DXGI path), and what the pointer looked like.
    #[cfg(windows)]
    base: Vec<u8>,
    #[cfg(windows)]
    last_cursor: (i32, i32, usize),
    /// DXGI has handed over a real picture (the first frame after opening is empty).
    #[cfg(windows)]
    dxgi_primed: bool,
    /// Use DXGI Desktop Duplication when sharing one monitor (on by default).
    pub use_dxgi: bool,
    /// Let Windows scale while copying (StretchBlt) instead of copying at full size and scaling
    /// on the processor. The processor way is faster on most PCs; kept for comparison.
    pub gdi_scaling: bool,
    /// Ask Windows to include layered windows explicitly (slower, makes the pointer flicker).
    pub capture_layered: bool,
}

impl Default for ScreenGrabber {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenGrabber {
    pub fn new() -> ScreenGrabber {
        ScreenGrabber {
            #[cfg(windows)]
            full: None,
            #[cfg(windows)]
            small: None,
            #[cfg(windows)]
            dxgi: None,
            #[cfg(windows)]
            dxgi_retry: None,
            #[cfg(windows)]
            base: Vec::new(),
            #[cfg(windows)]
            last_cursor: (i32::MIN, i32::MIN, 0),
            #[cfg(windows)]
            dxgi_primed: false,
            use_dxgi: true,
            gdi_scaling: false,
            capture_layered: false,
        }
    }

    /// Capture the whole virtual desktop, at most `max_w` pixels wide (aspect ratio kept), into
    /// `out` as BGRA. Returns the size.
    pub fn grab(&mut self, max_w: u32, out: &mut Vec<u8>) -> Option<(u32, u32)> {
        self.grab_area(None, max_w, out)
    }

    /// Like [`ScreenGrabber::grab_area`], also saying whether the picture changed since the last
    /// call: `Some(false)` = certainly the same (nothing to send), `Some(true)` = changed,
    /// `None` = unknown (the slower GDI way can't tell; compare it yourself).
    #[allow(unused_variables)]
    pub fn grab_changes(&mut self, area: Option<(i32, i32, i32, i32)>, max_w: u32, out: &mut Vec<u8>) -> Option<(u32, u32, Option<bool>)> {
        #[cfg(windows)]
        {
            if self.use_dxgi
                && let Some(a) = area
                && self.dxgi_retry.is_none_or(|t| std::time::Instant::now() >= t)
            {
                match self.grab_dxgi(a, max_w, out) {
                    Ok(Some(r)) => return Some(r),
                    // No picture from the graphics card yet: GDI for this one, DXGI stays ready.
                    Ok(None) => {}
                    // Not available now (UAC prompt, lock screen, rotated monitor…): GDI for a while.
                    Err(()) => {
                        self.dxgi = None;
                        self.dxgi_retry = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
                    }
                }
            }
            self.grab_area(area, max_w, out).map(|(w, h)| (w, h, None))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    #[cfg(windows)]
    fn grab_dxgi(&mut self, area: (i32, i32, i32, i32), max_w: u32, out: &mut Vec<u8>) -> Result<Option<(u32, u32, Option<bool>)>, ()> {
        let (x, y, w, h) = area;
        if self.dxgi.as_ref().is_none_or(|d| d.rect != area) {
            self.dxgi = None;
            self.dxgi = Some(dxgi::Dupl::open(area).ok_or(())?);
            self.base.clear();
            self.dxgi_primed = false;
        }
        let max_w = (max_w.max(64) as i32).min(w);
        let (tw, th) = if w > max_w { (max_w, ((h as i64 * max_w as i64) / w as i64).max(1) as i32) } else { (w, h) };
        let len = (tw as usize) * (th as usize) * 4;
        if self.base.len() != len {
            // New size (another quality): wait for a fresh picture at that size.
            self.base = vec![0; len];
            self.dxgi_primed = false;
        }
        let first = !self.dxgi_primed;
        let base = &mut self.base;
        let d = self.dxgi.as_mut().ok_or(())?;
        // A short wait while there's no picture yet, then just a look.
        let picture_changed = d
            .next(if first { 30 } else { 0 }, |pixels, pitch, hdr| {
                if let Some(lut) = hdr {
                    // HDR monitor: 16-bit linear light → 8-bit sRGB, scaled in the same pass.
                    downscale_f16_strided(pixels, w as u32, h as u32, pitch, lut, base, tw as u32, th as u32);
                } else if (tw, th) == (w, h) {
                    for row in 0..th as usize {
                        let s = &pixels[row * pitch..row * pitch + tw as usize * 4];
                        base[row * tw as usize * 4..(row + 1) * tw as usize * 4].copy_from_slice(s);
                    }
                } else {
                    downscale_bgra_strided(pixels, w as u32, h as u32, pitch, base, tw as u32, th as u32);
                }
            })?;
        if first && !picture_changed {
            return Ok(None); // no picture yet: GDI does this one
        }
        self.dxgi_primed = true;
        // The pointer isn't part of the duplicated picture: draw it (with its real shape) on a copy.
        let cursor = cursor_state();
        let cursor_moved = cursor != self.last_cursor;
        self.last_cursor = cursor;
        unsafe {
            use windows_sys::Win32::Graphics::Gdi::{GdiFlush, GetDC, ReleaseDC};
            let screen = GetDC(std::ptr::null_mut());
            let ok = grab::ensure_small(&mut self.small, screen, tw, th);
            ReleaseDC(std::ptr::null_mut(), screen);
            if !ok {
                return Err(());
            }
            let s = self.small.as_mut().ok_or(())?;
            s.pixels_mut().copy_from_slice(&self.base);
            draw_cursor_scaled(s.dc(), x, y, tw as f32 / w as f32, th as f32 / h as f32);
            GdiFlush();
            out.resize(len, 0);
            out.copy_from_slice(s.pixels());
        }
        Ok(Some((tw as u32, th as u32, Some(first || picture_changed || cursor_moved))))
    }

    /// Like [`ScreenGrabber::grab`], for one area of the desktop (a monitor) in virtual-desktop
    /// pixels; `None` = everything.
    #[allow(unused_variables)]
    pub fn grab_area(&mut self, area: Option<(i32, i32, i32, i32)>, max_w: u32, out: &mut Vec<u8>) -> Option<(u32, u32)> {
        #[cfg(windows)]
        {
            let (vx, vy, vw, vh) = virtual_screen();
            let (x, y, w, h) = area.unwrap_or((vx, vy, vw, vh));
            if w <= 0 || h <= 0 {
                return None;
            }
            let rop = if self.capture_layered { 0x00CC0020 | 0x40000000 } else { 0x00CC0020 };
            grab::grab(&mut self.full, &mut self.small, (x, y, w, h), max_w, self.gdi_scaling, rop, out)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }
}

/// The "SDR content brightness" of an HDR monitor, as a scRGB value (1.0 = 80 nits), found by its
/// GDI device name. None if Windows can't tell.
#[cfg(windows)]
fn sdr_white_level(device_name: &[u16; 32]) -> Option<f32> {
    use windows_sys::Win32::Devices::Display::*;
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
            return None;
        }
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = vec![std::mem::zeroed(); np as usize];
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![std::mem::zeroed(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()) != 0 {
            return None;
        }
        let name_len = device_name.iter().position(|c| *c == 0).unwrap_or(32);
        for p in &paths[..np as usize] {
            let mut src: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src.header.adapterId = p.sourceInfo.adapterId;
            src.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
                continue;
            }
            let n = src.viewGdiDeviceName.iter().position(|c| *c == 0).unwrap_or(32);
            if src.viewGdiDeviceName[..n] != device_name[..name_len] {
                continue;
            }
            let mut wl: DISPLAYCONFIG_SDR_WHITE_LEVEL = std::mem::zeroed();
            wl.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            wl.header.size = std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32;
            wl.header.adapterId = p.targetInfo.adapterId;
            wl.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut wl.header) != 0 {
                return None;
            }
            // SDRWhiteLevel is a multiplier of 80 nits, times 1000.
            return Some(wl.SDRWhiteLevel as f32 / 1000.0);
        }
        None
    }
}

/// Where the pointer is and which shape it has (to notice when it moves).
#[cfg(windows)]
fn cursor_state() -> (i32, i32, usize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{CURSORINFO, GetCursorInfo};
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 {
            return (i32::MIN, i32::MIN, 0);
        }
        (ci.ptScreenPos.x, ci.ptScreenPos.y, ci.hCursor as usize)
    }
}

/// Shrink a BGRA picture by averaging blocks of pixels (sharp text, no shimmer), using all cores.
pub fn downscale_bgra(src: &[u8], sw: u32, sh: u32, dst: &mut [u8], dw: u32, dh: u32) {
    downscale_bgra_strided(src, sw, sh, sw as usize * 4, dst, dw, dh)
}

/// 16-bit float → value, for the HDR table.
fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f32;
    let v = match e {
        0 => m * 2f32.powi(-24),
        31 => {
            if m == 0.0 {
                f32::INFINITY
            } else {
                0.0
            }
        }
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    };
    sign * v
}

/// Table from 16-bit linear-light values (scRGB, 1.0 = 80 nits) to 8-bit sRGB, where `white` is
/// the monitor's "SDR content brightness" (the value ordinary windows are drawn at).
pub fn hdr_lut(white: f32) -> Vec<u8> {
    let white = if white.is_finite() && white > 0.1 { white } else { 2.5 };
    (0..=u16::MAX)
        .map(|h| {
            let x = (half_to_f32(h) / white).clamp(0.0, 1.0);
            let s = if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
            (s * 255.0).round().clamp(0.0, 255.0) as u8
        })
        .collect()
}

/// Shrink a 16-bit float RGBA picture (rows `stride` bytes apart) into 8-bit BGRA through `lut`
/// (see [`hdr_lut`]), averaging blocks of pixels, on all cores.
#[allow(clippy::too_many_arguments)]
pub fn downscale_f16_strided(src: &[u8], sw: u32, sh: u32, stride: usize, lut: &[u8], dst: &mut [u8], dw: u32, dh: u32) {
    let (sw, sh, dw, dh) = (sw as usize, sh as usize, dw as usize, dh as usize);
    if dw == 0 || dh == 0 || sh == 0 || lut.len() < 65536 || stride < sw * 8 || src.len() < stride * (sh - 1) + sw * 8 || dst.len() < dw * dh * 4 {
        return;
    }
    let cols: Vec<(usize, usize)> = (0..dw)
        .map(|x| {
            let a = x * sw / dw;
            let b = ((x + 1) * sw / dw).max(a + 1).min(sw);
            (a, b)
        })
        .collect();
    let rows_per = dh.div_ceil(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 16));
    let ch = |b: &[u8], i: usize| lut[u16::from_le_bytes([b[i], b[i + 1]]) as usize] as u32;
    std::thread::scope(|scope| {
        for (chunk_i, chunk) in dst[..dw * dh * 4].chunks_mut(rows_per * dw * 4).enumerate() {
            let cols = &cols;
            scope.spawn(move || {
                let mut acc = vec![[0u32; 3]; dw];
                for (ri, row) in chunk.chunks_mut(dw * 4).enumerate() {
                    let y = chunk_i * rows_per + ri;
                    let ya = y * sh / dh;
                    let yb = ((y + 1) * sh / dh).max(ya + 1).min(sh);
                    for a in acc.iter_mut() {
                        *a = [0; 3];
                    }
                    for sy in ya..yb {
                        let line = &src[sy * stride..sy * stride + sw * 8];
                        for (x, &(a, b)) in cols.iter().enumerate() {
                            let s = &mut acc[x];
                            for px in line[a * 8..b * 8].chunks_exact(8) {
                                s[0] += ch(px, 0); // R
                                s[1] += ch(px, 2); // G
                                s[2] += ch(px, 4); // B
                            }
                        }
                    }
                    for (x, &(a, b)) in cols.iter().enumerate() {
                        let n = ((b - a) * (yb - ya)) as u32;
                        let s = acc[x];
                        let o = &mut row[x * 4..x * 4 + 4];
                        o[0] = (s[2] / n) as u8;
                        o[1] = (s[1] / n) as u8;
                        o[2] = (s[0] / n) as u8;
                        o[3] = 255;
                    }
                }
            });
        }
    });
}

/// Like [`downscale_bgra`], for a source whose rows are `stride` bytes apart.
pub fn downscale_bgra_strided(src: &[u8], sw: u32, sh: u32, stride: usize, dst: &mut [u8], dw: u32, dh: u32) {
    let (sw, sh, dw, dh) = (sw as usize, sh as usize, dw as usize, dh as usize);
    if dw == 0 || dh == 0 || sh == 0 || stride < sw * 4 || src.len() < stride * (sh - 1) + sw * 4 || dst.len() < dw * dh * 4 {
        return;
    }
    // Source column range of every output column.
    let cols: Vec<(usize, usize)> = (0..dw)
        .map(|x| {
            let a = x * sw / dw;
            let b = ((x + 1) * sw / dw).max(a + 1).min(sw);
            (a, b)
        })
        .collect();
    let rows_per = dh.div_ceil(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 16));
    std::thread::scope(|scope| {
        for (chunk_i, chunk) in dst[..dw * dh * 4].chunks_mut(rows_per * dw * 4).enumerate() {
            let cols = &cols;
            scope.spawn(move || {
                let mut acc = vec![[0u32; 4]; dw];
                for (ri, row) in chunk.chunks_mut(dw * 4).enumerate() {
                    let y = chunk_i * rows_per + ri;
                    let ya = y * sh / dh;
                    let yb = ((y + 1) * sh / dh).max(ya + 1).min(sh);
                    for a in acc.iter_mut() {
                        *a = [0; 4];
                    }
                    for sy in ya..yb {
                        let line = &src[sy * stride..sy * stride + sw * 4];
                        for (x, &(a, b)) in cols.iter().enumerate() {
                            let s = &mut acc[x];
                            for px in line[a * 4..b * 4].chunks_exact(4) {
                                s[0] += px[0] as u32;
                                s[1] += px[1] as u32;
                                s[2] += px[2] as u32;
                            }
                        }
                    }
                    for (x, &(a, b)) in cols.iter().enumerate() {
                        let n = ((b - a) * (yb - ya)) as u32;
                        let s = acc[x];
                        let o = &mut row[x * 4..x * 4 + 4];
                        o[0] = (s[0] / n) as u8;
                        o[1] = (s[1] / n) as u8;
                        o[2] = (s[2] / n) as u8;
                        o[3] = 255;
                    }
                }
            });
        }
    });
}

#[cfg(windows)]
mod grab {
    use windows_sys::Win32::Graphics::Gdi::*;

    /// A memory drawing surface whose pixels we can read directly.
    pub struct Dib {
        dc: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u8,
        w: i32,
        h: i32,
    }

    // The handles are only used from the thread that owns the grabber.
    unsafe impl Send for Dib {}

    impl Drop for Dib {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bmp as HGDIOBJ);
                DeleteDC(self.dc);
            }
        }
    }

    impl Dib {
        pub fn pixels(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.bits, (self.w as usize) * (self.h as usize) * 4) }
        }
        pub fn pixels_mut(&mut self) -> &mut [u8] {
            unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w as usize) * (self.h as usize) * 4) }
        }
        pub fn dc(&self) -> HDC {
            self.dc
        }
    }

    /// Make sure `slot` holds a w×h surface.
    pub fn ensure_small(slot: &mut Option<Dib>, screen: HDC, w: i32, h: i32) -> bool {
        ensure(slot, screen, w, h)
    }

    fn make(screen: HDC, w: i32, h: i32) -> Option<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(screen);
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            info.bmiHeader.biHeight = -h; // top-down rows
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp as HGDIOBJ);
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, std::ptr::null_mut());
            Some(Dib { dc, bmp, old, bits: bits as *mut u8, w, h })
        }
    }

    fn ensure(slot: &mut Option<Dib>, screen: HDC, w: i32, h: i32) -> bool {
        if slot.as_ref().is_none_or(|d| d.w != w || d.h != h) {
            *slot = None;
            *slot = make(screen, w, h);
        }
        slot.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn grab(
        full: &mut Option<Dib>,
        small: &mut Option<Dib>,
        (x, y, w, h): (i32, i32, i32, i32),
        max_w: u32,
        gdi_scaling: bool,
        rop: u32,
        out: &mut Vec<u8>,
    ) -> Option<(u32, u32)> {
        unsafe {
            let max_w = (max_w.max(64) as i32).min(w);
            let (tw, th) = if w > max_w { (max_w, ((h as i64 * max_w as i64) / w as i64).max(1) as i32) } else { (w, h) };
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return None;
            }
            let len = (tw as usize) * (th as usize) * 4;
            out.resize(len, 0);
            let ok = if (tw, th) == (w, h) {
                // Same size: one plain copy.
                let ok = ensure(full, screen, w, h) && {
                    let d = full.as_ref().unwrap();
                    BitBlt(d.dc, 0, 0, w, h, screen, x, y, rop) != 0
                };
                ReleaseDC(std::ptr::null_mut(), screen);
                if ok {
                    let d = full.as_ref().unwrap();
                    super::draw_cursor_scaled(d.dc, x, y, 1.0, 1.0);
                    GdiFlush();
                    out.copy_from_slice(d.pixels());
                }
                ok
            } else if gdi_scaling {
                let ok = ensure(small, screen, tw, th) && {
                    let d = small.as_ref().unwrap();
                    StretchBlt(d.dc, 0, 0, tw, th, screen, x, y, w, h, rop) != 0
                };
                ReleaseDC(std::ptr::null_mut(), screen);
                if ok {
                    let d = small.as_ref().unwrap();
                    super::draw_cursor_scaled(d.dc, x, y, tw as f32 / w as f32, th as f32 / h as f32);
                    GdiFlush();
                    out.copy_from_slice(d.pixels());
                }
                ok
            } else {
                // Full-size copy, pointer drawn in, then shrunk on all cores.
                let ok = ensure(full, screen, w, h) && {
                    let d = full.as_ref().unwrap();
                    BitBlt(d.dc, 0, 0, w, h, screen, x, y, rop) != 0
                };
                ReleaseDC(std::ptr::null_mut(), screen);
                if ok {
                    let d = full.as_ref().unwrap();
                    super::draw_cursor_scaled(d.dc, x, y, 1.0, 1.0);
                    GdiFlush();
                    super::downscale_bgra(d.pixels(), w as u32, h as u32, out, tw as u32, th as u32);
                }
                ok
            };
            ok.then_some((tw as u32, th as u32))
        }
    }
}

/// DXGI Desktop Duplication: the graphics card hands over one monitor's picture, only when it
/// changed. Much faster than copying the screen with GDI (a few ms instead of tens).
#[cfg(windows)]
mod dxgi {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;

    fn dbg_err(what: &str, e: windows::core::Error) -> windows::core::Error {
        if std::env::var("LANCC_DXGI_DEBUG").is_ok() {
            eprintln!("DXGI {what} failed: {e:?}");
        }
        e
    }

    pub struct Dupl {
        pub rect: (i32, i32, i32, i32),
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        dup: IDXGIOutputDuplication,
        /// CPU-readable copy, made to match the first picture.
        staging: Option<ID3D11Texture2D>,
        /// HDR monitors hand over 16-bit float pictures: the conversion table (None = 8-bit BGRA).
        hdr_lut: Option<Vec<u8>>,
        /// The monitor's GDI name (\\.\DISPLAY1), to find its SDR brightness.
        device_name: [u16; 32],
    }

    // Used only from the thread that owns the grabber.
    unsafe impl Send for Dupl {}

    impl Dupl {
        /// Duplicate the monitor whose desktop rectangle is `rect` (x, y, w, h).
        pub fn open(rect: (i32, i32, i32, i32)) -> Option<Dupl> {
            unsafe {
                let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| dbg_err("factory", e)).ok()?;
                for a in 0..16 {
                    let Ok(adapter) = factory.EnumAdapters1(a) else { break };
                    for o in 0..16 {
                        let Ok(output) = adapter.EnumOutputs(o) else { break };
                        let Ok(desc) = output.GetDesc() else { continue };
                        let r = desc.DesktopCoordinates;
                        if std::env::var("LANCC_DXGI_DEBUG").is_ok() {
                            eprintln!("output {:?} rot {:?} want {:?}", (r.left, r.top, r.right - r.left, r.bottom - r.top), desc.Rotation, rect);
                        }
                        if (r.left, r.top, r.right - r.left, r.bottom - r.top) != rect {
                            continue;
                        }
                        // Rotated monitors come out sideways: leave those to GDI.
                        if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                            return None;
                        }
                        let mut device = None;
                        let mut context = None;
                        D3D11CreateDevice(
                            &adapter,
                            D3D_DRIVER_TYPE_UNKNOWN,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            None,
                            D3D11_SDK_VERSION,
                            Some(&mut device),
                            None,
                            Some(&mut context),
                        )
                        .map_err(|e| dbg_err("device", e))
                        .ok()?;
                        let (device, context) = (device?, context?);
                        // (DuplicateOutput1 needs Windows 10 1803+ and a per-monitor DPI-aware process,
                        // which the app is; otherwise fall back to the older call.)
                        // HDR monitors only hand over real pixels when 16-bit float is accepted too;
                        // ordinary monitors get 8-bit BGRA.
                        let formats = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
                        let dup = match output.cast::<IDXGIOutput5>() {
                            Ok(o5) => o5
                                .DuplicateOutput1(&device, 0, &formats)
                                .map_err(|e| dbg_err("duplicate1", e))
                                .ok(),
                            Err(e) => {
                                dbg_err("output5", e);
                                None
                            }
                        };
                        if std::env::var("LANCC_DXGI_DEBUG").is_ok() {
                            eprintln!("duplicate1 used: {}", dup.is_some());
                        }
                        let dup = match dup {
                            Some(d) => d,
                            None => {
                                let output1: IDXGIOutput1 = output.cast().ok()?;
                                output1.DuplicateOutput(&device).map_err(|e| dbg_err("duplicate", e)).ok()?
                            }
                        };
                        let dd = dup.GetDesc();
                        if std::env::var("LANCC_DXGI_DEBUG").is_ok() {
                            eprintln!("mode {:?} {}x{}", dd.ModeDesc.Format, dd.ModeDesc.Width, dd.ModeDesc.Height);
                        }
                        return Some(Dupl { rect, device, context, dup, staging: None, hdr_lut: None, device_name: desc.DeviceName });
                    }
                }
                None
            }
        }

        /// Wait up to `wait_ms` for a new picture. If there is one, `f` gets its pixels (BGRA,
        /// rows `pitch` bytes apart) and the result is true; false = nothing new. Err = the
        /// duplication was lost (desktop switch, resolution change): open it again.
        pub fn next(&mut self, wait_ms: u32, f: impl FnOnce(&[u8], usize, Option<&[u8]>)) -> Result<bool, ()> {
            unsafe {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource: Option<IDXGIResource> = None;
                let got = self.dup.AcquireNextFrame(wait_ms, &mut info, &mut resource);
                if std::env::var("LANCC_DXGI_DEBUG").is_ok() {
                    eprintln!("acquire({wait_ms}) -> {:?} present={} frames={}", got.as_ref().err().map(|e| e.code()), info.LastPresentTime, info.AccumulatedFrames);
                }
                match got {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                    Err(_) => return Err(()),
                }
                let result = (|| -> Result<bool, ()> {
                    // No new picture (only the pointer moved, or the empty first frame after opening).
                    if info.LastPresentTime == 0 {
                        return Ok(false);
                    }
                    let tex: ID3D11Texture2D = resource.as_ref().ok_or(())?.cast().map_err(|_| ())?;
                    if self.staging.is_none() {
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        tex.GetDesc(&mut desc);
                        if std::env::var("LANCC_DXGI_DEBUG").is_ok() {
                            eprintln!("picture {:?} {}x{}", desc.Format, desc.Width, desc.Height);
                        }
                        // 8-bit BGRA, or 16-bit float on HDR monitors; the expected size (else GDI).
                        if (desc.Width as i32, desc.Height as i32) != (self.rect.2, self.rect.3) {
                            return Err(());
                        }
                        if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                            let white = super::sdr_white_level(&self.device_name).unwrap_or(2.5);
                            if std::env::var("LANCC_DXGI_DEBUG").is_ok() {
                                eprintln!("HDR monitor, SDR white level {white}");
                            }
                            self.hdr_lut = Some(super::hdr_lut(white));
                        } else if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                            return Err(());
                        }
                        let staging_desc = D3D11_TEXTURE2D_DESC {
                            Width: desc.Width,
                            Height: desc.Height,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: desc.Format,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Usage: D3D11_USAGE_STAGING,
                            BindFlags: 0,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            MiscFlags: 0,
                        };
                        let mut staging = None;
                        self.device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).map_err(|e| { dbg_err("staging", e); })?;
                        self.staging = staging;
                    }
                    let staging = self.staging.as_ref().ok_or(())?;
                    self.context.CopyResource(staging, &tex);
                    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                    self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).map_err(|_| ())?;
                    let pitch = map.RowPitch as usize;
                    let h = self.rect.3.max(0) as usize;
                    let w = self.rect.2.max(0) as usize;
                    let bpp = if self.hdr_lut.is_some() { 8 } else { 4 };
                    if !map.pData.is_null() && pitch >= w * bpp && h > 0 {
                        let pixels = std::slice::from_raw_parts(map.pData as *const u8, pitch * (h - 1) + w * bpp);
                        f(pixels, pitch, self.hdr_lut.as_deref());
                    }
                    self.context.Unmap(staging, 0);
                    Ok(true)
                })();
                let _ = self.dup.ReleaseFrame();
                result
            }
        }
    }
}

#[cfg(windows)]
unsafe fn draw_cursor_scaled(dc: windows_sys::Win32::Graphics::Gdi::HDC, origin_x: i32, origin_y: i32, sx: f32, sy: f32) {
    use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, ICONINFO,
    };
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() {
            return;
        }
        let mut ii: ICONINFO = std::mem::zeroed();
        let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
            if !ii.hbmMask.is_null() {
                DeleteObject(ii.hbmMask as HGDIOBJ);
            }
            if !ii.hbmColor.is_null() {
                DeleteObject(ii.hbmColor as HGDIOBJ);
            }
            (ii.xHotspot as i32, ii.yHotspot as i32)
        } else {
            (0, 0)
        };
        let x = ((ci.ptScreenPos.x - origin_x) as f32 * sx) as i32 - hx;
        let y = ((ci.ptScreenPos.y - origin_y) as f32 * sy) as i32 - hy;
        DrawIconEx(dc, x, y, ci.hCursor, 0, 0, 0, std::ptr::null_mut(), DI_NORMAL);
    }
}

/// Why remote control can't see or use this PC right now, if so (in plain words), e.g. while
/// Windows shows a security prompt (UAC) or the lock screen, or when the window in front runs as
/// administrator (Windows then ignores mouse and keyboard sent by normal programs).
pub fn remote_blocker() -> Option<String> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME};
        // 1. The secure desktop (UAC prompt, Ctrl+Alt+Del, lock screen) can't be opened or isn't "Default".
        let desk = OpenInputDesktop(0, 0, 0x0001 /* DESKTOP_READOBJECTS */);
        if desk.is_null() {
            return Some("Windows is showing a security prompt or the lock screen on that PC: only someone sitting there can answer it. The picture continues afterwards.".into());
        }
        let mut name = [0u16; 64];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(desk as _, UOI_NAME, name.as_mut_ptr() as *mut _, (name.len() * 2) as u32, &mut needed);
        CloseDesktop(desk);
        if ok != 0 {
            let n = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            if !String::from_utf16_lossy(&name[..n]).eq_ignore_ascii_case("Default") {
                return Some("Windows is showing a security prompt or the lock screen on that PC: only someone sitting there can answer it. The picture continues afterwards.".into());
            }
        }
        // 2. The window in front runs as administrator and this app doesn't (and its
        //    administrator helper isn't running).
        if admin_window_in_front() && !crate::admin_input::running() {
            return Some(ADMIN_WINDOW_BLOCKS.into());
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// What the viewer reads while an administrator window blocks remote control.
pub const ADMIN_WINDOW_BLOCKS: &str = "The window in front on that PC runs as administrator, so Windows ignores remote mouse and keyboard there (even Alt+Tab). Someone at that PC can press \"Allow admin windows\" on the red bar, or close that window. To make it always work, turn on \"Control administrator windows\" in that PC's Settings.";

/// This program itself runs as administrator.
pub fn running_as_admin() -> bool {
    #[cfg(windows)]
    unsafe {
        process_elevated(windows_sys::Win32::System::Threading::GetCurrentProcess())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The window in front runs as administrator while this app doesn't: Windows then drops the
/// mouse and keyboard this app sends.
pub fn admin_window_in_front() -> bool {
    #[cfg(windows)]
    unsafe {
        !process_elevated(windows_sys::Win32::System::Threading::GetCurrentProcess()) && foreground_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
unsafe fn process_elevated(process: windows_sys::Win32::Foundation::HANDLE) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return true; // can't look inside: it's above us
        }
        let mut elevation: TOKEN_ELEVATION = std::mem::zeroed();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

/// Does the window in front belong to a program running as administrator?
#[cfg(windows)]
unsafe fn foreground_elevated() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false; // can't tell: don't raise a false alarm
        }
        let elevated = process_elevated(process);
        CloseHandle(process);
        elevated
    }
}

// ------------------------------------------------- functions of newer Windows 10 versions
//
// Looked up when needed: linking them directly would stop the whole program from starting on an
// older Windows 10 ("The procedure entry point … could not be located").

#[cfg(windows)]
fn user32_fn(name: &[u8]) -> Option<unsafe extern "system" fn() -> isize> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    debug_assert!(name.ends_with(&[0]));
    unsafe {
        let dll: Vec<u16> = "user32.dll\0".encode_utf16().collect();
        let mut m = GetModuleHandleW(dll.as_ptr());
        if m.is_null() {
            m = LoadLibraryW(dll.as_ptr());
        }
        if m.is_null() {
            return None;
        }
        GetProcAddress(m, name.as_ptr())
    }
}

/// The screen's dots per inch from GDI (works on every Windows).
#[cfg(windows)]
fn screen_dpi() -> u32 {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSX, ReleaseDC};
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            return 96;
        }
        let d = GetDeviceCaps(dc, LOGPIXELSX as _);
        ReleaseDC(std::ptr::null_mut(), dc);
        if d > 0 { d as u32 } else { 96 }
    }
}

/// Dots per inch of a window (96 = 100 %). Windows 10 1607+, else the screen's.
#[cfg(windows)]
pub fn dpi_for_window(hwnd: windows_sys::Win32::Foundation::HWND) -> u32 {
    if let Some(f) = user32_fn(b"GetDpiForWindow\0") {
        let f: unsafe extern "system" fn(windows_sys::Win32::Foundation::HWND) -> u32 = unsafe { std::mem::transmute(f) };
        let d = unsafe { f(hwnd) };
        if d != 0 {
            return d;
        }
    }
    screen_dpi()
}

/// The system's dots per inch (96 = 100 %). Windows 10 1607+, else the screen's.
#[cfg(windows)]
pub fn dpi_for_system() -> u32 {
    if let Some(f) = user32_fn(b"GetDpiForSystem\0") {
        let f: unsafe extern "system" fn() -> u32 = unsafe { std::mem::transmute(f) };
        let d = unsafe { f() };
        if d != 0 {
            return d;
        }
    }
    screen_dpi()
}

/// Sharp drawing on every monitor: per-monitor DPI awareness (Windows 10 1703+), else the older
/// system-wide kind.
#[cfg(windows)]
pub fn make_dpi_aware() {
    if let Some(f) = user32_fn(b"SetProcessDpiAwarenessContext\0") {
        let f: unsafe extern "system" fn(isize) -> i32 = unsafe { std::mem::transmute(f) };
        if unsafe { f(-4) } != 0 {
            return; // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
        }
    }
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
    }
}

/// Path of the running program.
pub fn current_exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// Like [`run_elevated`], but the program's window is shown (used for the administrator PowerShell).
pub fn run_elevated_visible(program: &str, args: &str) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let op = wide("runas");
        let p = wide(program);
        let a = wide(args);
        let r = ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), p.as_ptr(), a.as_ptr(), std::ptr::null(), SW_SHOWNORMAL);
        if (r as isize) <= 32 {
            return Err(anyhow!("permission was not granted"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (program, args);
        Err(anyhow!("only available on Windows"))
    }
}
