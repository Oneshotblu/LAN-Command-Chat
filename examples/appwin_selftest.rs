//! Self-test of "Single app" capture on this PC (Windows): opens Notepad, finds its window with the functions of
//! the app mode, takes its zone 30 times the way the host does and says which way was used (DXGI or GDI), how
//! big the picture is, how long a picture takes and whether it is not all black. It closes the Notepad window it
//! opened when done.
//!
//! `cargo run --release --example appwin_selftest`

#[cfg(not(windows))]
fn main() {
    println!("This test is for Windows PCs.");
}

#[cfg(windows)]
fn main() {
    use std::time::{Duration, Instant};

    use lancc::platform::{self, ScreenGrabber, SystemWindows, WindowSystem};
    use lancc::remote::{Area, app_candidates, app_zone, zone_windows};
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WM_CLOSE};

    const FRAMES: usize = 30;
    const MAX_W: u32 = 1600;

    platform::make_dpi_aware(); // as the program does: all coordinates are real pixels
    let ws = SystemWindows;
    let notepads = |ws: &SystemWindows| -> Vec<(u64, u32)> {
        let all = ws.windows(true);
        app_candidates(&all, std::process::id()).into_iter().filter(|w| w.exe.eq_ignore_ascii_case("notepad.exe")).map(|w| (w.hwnd, w.pid)).collect()
    };
    let before = notepads(&ws);
    let mut child = std::process::Command::new("notepad.exe").spawn().expect("Notepad didn't start");
    let started = Instant::now();
    let (hwnd, pid) = loop {
        if let Some(&w) = notepads(&ws).iter().find(|w| !before.contains(w)) {
            break w;
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            panic!("no new Notepad window within 20 s");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    std::thread::sleep(Duration::from_millis(1500)); // let it draw itself

    // What the host does every round: find the window again and work out the zone.
    let desktop = platform::virtual_screen();
    let zone_now = |ws: &SystemWindows| -> Option<Area> {
        let all = ws.windows(false);
        let me = all.iter().find(|w| w.hwnd == hwnd && w.pid == pid && w.shown && !w.minimized)?;
        app_zone(me.rect, &zone_windows(&all, hwnd, pid), desktop)
    };
    let zone = zone_now(&ws).expect("the Notepad window has no zone on the desktop");
    println!("Notepad: window {hwnd:#x}, process {pid}, zone {zone:?} on a desktop of {desktop:?}");
    let t = Instant::now();
    for _ in 0..100 {
        zone_now(&ws);
    }
    println!("window list + zone: {:.2} ms per round", t.elapsed().as_secs_f64() * 10.0);

    // `moving`: the window is nudged one pixel before every picture, so every picture is a new one for the graphics card.
    let run = |label: &str, use_dxgi: bool, moving: bool| {
        let mut grabber = ScreenGrabber::new();
        grabber.use_dxgi = use_dxgi;
        let mut out = Vec::new();
        let (mut dxgi, mut gdi) = ((0, Duration::ZERO), (0, Duration::ZERO));
        let (mut size, mut lit) = ((0, 0), false);
        for i in 0..FRAMES {
            if moving {
                let r = ws.windows(false).into_iter().find(|w| w.hwnd == hwnd).map_or(zone, |w| w.rect);
                // SAFETY: a plain call on the window opened here.
                unsafe { SetWindowPos(hwnd as usize as _, std::ptr::null_mut(), r.0 + if i % 2 == 0 { 1 } else { -1 }, r.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
                std::thread::sleep(Duration::from_millis(40));
            }
            let area = zone_now(&ws).unwrap_or(zone);
            let t = Instant::now();
            let got = grabber.grab_changes(Some(area), MAX_W, &mut out);
            let took = t.elapsed();
            let Some((w, h, hint)) = got else { continue };
            let slot = if hint.is_some() { &mut dxgi } else { &mut gdi };
            (slot.0, slot.1) = (slot.0 + 1, slot.1 + took);
            size = (w, h);
            lit |= out.chunks_exact(4).any(|p| p[..3].iter().any(|&c| c != 0));
        }
        let avg = |(n, d): (u32, Duration)| if n == 0 { "-".to_string() } else { format!("{:.2} ms", d.as_secs_f64() * 1000.0 / n as f64) };
        println!(
            "{label}: {FRAMES} pictures, {} by DXGI (avg {}), {} by GDI (avg {}); picture {}x{}; not all black: {lit}",
            dxgi.0, avg(dxgi), gdi.0, avg(gdi), size.0, size.1
        );
    };
    run("window still, real path", true, false);
    run("window still, GDI only", false, false);
    run("window moving, real path", true, true);
    run("window moving, GDI only", false, true);

    // Close only the window opened here (Notepad may keep other windows in the same process).
    // SAFETY: a plain call on the window opened here.
    unsafe { PostMessageW(hwnd as usize as _, WM_CLOSE, 0, 0) };
    let closing = Instant::now();
    while ws.windows(false).iter().any(|w| w.hwnd == hwnd) && closing.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let closed = !ws.windows(false).iter().any(|w| w.hwnd == hwnd);
    if !closed && child.id() == pid {
        let _ = child.kill();
    }
    println!("Notepad window closed: {closed}");
}
