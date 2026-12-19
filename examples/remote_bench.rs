//! End-to-end bench of the remote-control pipeline on this PC, over 127.0.0.1 (nothing leaves the machine).
//!
//! `cargo run --release --example remote_bench [filter]`   (`SECS=10` per case, `GRAB=dxgi|gdi`, `CLIP=image|text`,
//! `LINK=30` = a network that carries 30 Mbit/s towards the viewer; `--grab` = only the screen capture)
//!
//! Three processes, so the CPU of each side is its own: this one is the *viewer* (real `run_viewer`: it decodes the
//! pictures like the app does); `--host` is a real host (real DXGI/GDI capture of the screen, real encoder, input
//! injection replaced by a counter); `--anim` animates a window so the screen has something to send. The host
//! paints a 16-bit clock (ms) into the top-left corner of every new capture; the viewer reads it back from the
//! decoded picture, so latency = capture on the host -> picture decoded on the viewer.
//!
//! The lines ending in `//v14` use what 1.4.0 added: to compare with 1.3.3 delete them (and uncomment the
//! `//v133 ` ones) in a copy of this file inside a worktree of that version.

#[path = "../tests/common/mod.rs"]
mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lancc::platform::{self, ScreenGrabber};
use lancc::remote::{self, Canvas, HostControl, InputEvent, RemoteRequest, ViewerEvent};
use lancc::transport::{NodeEvent, SendTarget};

// ------------------------------------------------------------------ shared helpers

/// Milliseconds on the system clock, modulo 65536 (what the marker carries; all processes share this clock).
fn now_ms16() -> u16 {
    (SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() / 1000 & 0xFFFF) as u16
}

/// Paint `value` as 16 black/white blocks of 16x16 pixels in the top-left corner of a BGRA picture.
fn paint_marker(bgra: &mut [u8], width: u32, height: u32, value: u16) {
    if width < 256 || height < 16 {
        return;
    }
    for bit in 0..16u32 {
        let v = if value >> bit & 1 == 1 { 255 } else { 0 };
        for y in 0..16usize {
            let row = y * width as usize * 4 + bit as usize * 64;
            for px in bgra[row..row + 64].chunks_exact_mut(4) {
                px.copy_from_slice(&[v, v, v, 255]);
            }
        }
    }
}

/// Read the marker back from a decoded RGBA picture.
fn read_marker(c: &Canvas) -> u16 {
    if c.width < 256 || c.height < 16 || c.rgba.len() < c.width as usize * 4 * 16 {
        return 0;
    }
    (0..16u32).fold(0u16, |acc, bit| {
        let i = (8 * c.width as usize + bit as usize * 16 + 8) * 4;
        acc | (u16::from(c.rgba[i] > 127) << bit)
    })
}

fn bytes_of(c: &Canvas) -> u64 { c.bytes } //v14
//v133 fn bytes_of(_: &Canvas) -> u64 { 0 }
fn rtt_of(c: &Canvas) -> f64 { c.rtt.map_or(f64::NAN, |r| r.as_secs_f64() * 1000.0) } //v14
//v133 fn rtt_of(_: &Canvas) -> f64 { f64::NAN }

/// CPU time (user + kernel) this process has used, in ms.
fn process_cpu_ms() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: plain out-parameters.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
    let ms = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) as f64 / 10_000.0;
    ms(kernel) + ms(user)
}

// ------------------------------------------------------------------ animation process

/// A window with a moving pattern, redrawn about 60 times a second, so every screen capture has news.
fn anim() {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let (w, h) = (960i32, 540i32);
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let title: Vec<u16> = "remote bench animation\0".encode_utf16().collect();
    // SAFETY: plain Win32 calls with valid pointers; the window belongs to this thread, which pumps its messages.
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_VISIBLE,
            200,
            150,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            eprintln!("anim: no window");
            return;
        }
        let mut pixels = vec![0u32; (w * h) as usize];
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let started = Instant::now();
        let mut t = 0u32;
        while started.elapsed() < Duration::from_secs(1800) {
            for (y, row) in pixels.chunks_exact_mut(w as usize).enumerate() {
                for (x, px) in row.iter_mut().enumerate() {
                    let v = (x as u32 + t * 3) ^ (y as u32 * 2 + t);
                    *px = (v & 0xFF) << 16 | ((v >> 1) & 0xFF) << 8 | ((x as u32 * y as u32 + t) & 0xFF);
                }
            }
            let dc = GetDC(hwnd);
            StretchDIBits(dc, 0, 0, w, h, 0, 0, w, h, pixels.as_ptr().cast(), &bmi, DIB_RGB_COLORS, SRCCOPY);
            ReleaseDC(hwnd, dc);
            let (x, y) = (200 + ((t as f32 * 0.05).sin() * 150.0) as i32, 150 + ((t as f32 * 0.037).cos() * 80.0) as i32);
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            t += 1;
            std::thread::sleep(Duration::from_millis(16));
        }
        DestroyWindow(hwnd);
    }
}

// ------------------------------------------------------------------ capture only

/// `--grab`: how long one capture of the first monitor takes (the animation must be running), and how often it is new.
fn grab_only(gdi: bool) {
    let mon = platform::monitors();
    let m = &mon[0];
    let area = Some((m.x, m.y, m.w, m.h));
    let mut grabber = ScreenGrabber::new();
    grabber.use_dxgi = !gdi;
    let mut out = Vec::new();
    for _ in 0..20 {
        grabber.grab_changes(area, 3840, &mut out);
        std::thread::sleep(Duration::from_millis(16));
    }
    let (mut n, mut fresh, mut total, mut worst) = (0u32, 0u32, Duration::ZERO, Duration::ZERO);
    let (cpu0, t0) = (process_cpu_ms(), Instant::now());
    while t0.elapsed() < Duration::from_secs(5) {
        let t = Instant::now();
        let r = grabber.grab_changes(area, 3840, &mut out);
        let d = t.elapsed();
        (n, total, worst) = (n + 1, total + d, worst.max(d));
        fresh += u32::from(r.is_some_and(|r| r.2 != Some(false)));
        std::thread::sleep(Duration::from_millis(16));
    }
    println!(
        "monitor {}x{} ({}): {n} grabs, {fresh} new, mean {:.2} ms, worst {:.1} ms, CPU {:.1}%",
        m.w,
        m.h,
        if gdi { "GDI" } else { "DXGI" },
        total.as_secs_f64() * 1000.0 / f64::from(n),
        worst.as_secs_f64() * 1000.0,
        (process_cpu_ms() - cpu0) / 10.0 / t0.elapsed().as_secs_f64()
    );
}

// v14 begin
// ------------------------------------------------------------------ clipboard only

/// `--clip`: what one look at the clipboard costs while a screenshot is on it (the sessions do this twice a second,
/// on each side), and what it costs when only the sequence number says whether anything changed.
fn clip_only() {
    let Some(restore) = clipboard_with_picture() else { return println!("no clipboard") };
    let mut cb = remote::system_clipboard()().expect("clipboard");
    let (t, cpu0) = (Instant::now(), process_cpu_ms());
    let looks = 20;
    for _ in 0..looks {
        let _ = std::hint::black_box(cb.get());
    }
    println!(
        "{looks} looks at a 3840x2160 picture on the clipboard: {:.1} ms each (CPU {:.1} ms each)",
        t.elapsed().as_secs_f64() * 1000.0 / f64::from(looks),
        (process_cpu_ms() - cpu0) / f64::from(looks)
    );
    restore();
}
// v14 end

// ------------------------------------------------------------------ host process

// v14 begin
/// Sound that is never silent (about -60 dB, so the viewer's speakers stay quiet): 20 ms packets in real time.
fn noise_source() -> lancc::audio::Source {
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    Arc::new(|mut on_packet, _pid| {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || {
            let (mut next, mut x) = (Instant::now(), 12345u32);
            while !flag.load(Ordering::Relaxed) {
                let pcm = (0..lancc::audio::PACKET_SAMPLES)
                    .map(|_| {
                        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (x >> 24) as i16 % 41 - 20
                    })
                    .collect();
                on_packet(pcm);
                next += Duration::from_millis(20);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Ok(Box::new(Stop(stop)) as Box<dyn Send>)
    })
}

// v14 end

fn host(args: &[String]) {
    let flag = |name: &str| args.iter().any(|a| a == name);
    let (audio, clip, gdi) = (flag("--audio"), flag("--clip"), flag("--gdi"));
    let node = common::start_node("HOST");
    println!("READY {} {}", node.addr.port(), node.identity.device_id);
    let _ = std::io::stdout().flush();
    let (channel, request) = common::wait_for(&node.rx, 60, |ev| match ev {
        NodeEvent::RemoteRequest { channel, request, .. } => Some((channel.clone(), request.clone())),
        _ => None,
    });
    let req = RemoteRequest::parse(&request);
    let mut ctl = HostControl::with_monitors(true, platform::virtual_screen(), platform::monitors());
    ctl.video.store(req.wants_h264(), Ordering::Relaxed);
    ctl.pyrowave.store(req.wants_pyrowave() && lancc::pyrowave::available(), Ordering::Relaxed);
    ctl.audio = audio.then(noise_source); //v14
    ctl.clipboard = (clip && req.clip).then(remote::system_clipboard); //v14
    remote::accept(&channel, true, &ctl).expect("accept");

    // The viewer says BEGIN / END around the part that counts; the answer is the CPU used between them.
    std::thread::spawn(move || {
        let mut begin: Option<(f64, Instant)> = None;
        for line in std::io::stdin().lines().map_while(Result::ok) {
            match line.trim() {
                "BEGIN" => begin = Some((process_cpu_ms(), Instant::now())),
                "END" => {
                    if let Some((cpu0, t0)) = begin.take() {
                        println!("REPORT cpu={:.1}", (process_cpu_ms() - cpu0) / 10.0 / t0.elapsed().as_secs_f64());
                        let _ = std::io::stdout().flush();
                    }
                }
                _ => {}
            }
        }
    });

    let mut grabber = ScreenGrabber::new();
    grabber.use_dxgi = !gdi;
    let (mut marker, mut raw): (u16, Vec<u8>) = (0, Vec::new());
    let capture = move |area: Option<(i32, i32, i32, i32)>, max_w: u32, out: &mut Vec<u8>| -> Option<(u32, u32, Option<bool>)> {
        let (w, h, hint) = grabber.grab_changes(area, max_w, out)?;
        // A new capture gets a new clock value; one the graphics card says is the same keeps the old one.
        let changed = match hint {
            Some(c) => c,
            None => {
                let same = raw.len() == out.len() && !frames_differ(&raw, out, w, h);
                raw.clone_from(out);
                !same
            }
        };
        if changed {
            marker = now_ms16();
        }
        paint_marker(out, w, h, marker);
        Some((w, h, hint))
    };
    let injected = Arc::new(AtomicU64::new(0));
    let counter = injected.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(move |_: &InputEvent| {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    let reason = remote::run_host(channel, ctl, capture, inject);
    println!("ENDED {reason} (input events: {})", injected.load(Ordering::Relaxed));
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}

fn frames_differ(a: &[u8], b: &[u8], w: u32, h: u32) -> bool {
    lancc::frames::changed_tiles(a, b, w, h, 64).2.iter().any(|&c| c)
}

// ------------------------------------------------------------------ slow network (LINK=<Mbit/s>)

/// A TCP relay on 127.0.0.1 that lets the host's pictures through at `mbit` Mbit/s (a slow Wi-Fi) and everything
/// else (input, acknowledgements) at once. Gives the port the viewer connects to instead of the host's.
fn slow_link(host_port: u16, mbit: f64) -> u16 {
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    let listener = TcpListener::bind((common::LOCAL, 0)).expect("relay");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for viewer in listener.incoming().flatten() {
            let Ok(host) = TcpStream::connect((common::LOCAL, host_port)) else { continue };
            for s in [&viewer, &host] {
                let _ = s.set_nodelay(true);
            }
            let pairs = [(host.try_clone().unwrap(), viewer.try_clone().unwrap(), Some(mbit)), (viewer, host, None)];
            for (mut from, mut to, limit) in pairs {
                std::thread::spawn(move || {
                    let (mut buf, mut free_at) = ([0u8; 2048], Instant::now());
                    while let Ok(n) = from.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        if let Some(m) = limit {
                            // The wire is busy until `free_at`; the pause is only taken once it is long enough to sleep.
                            free_at = free_at.max(Instant::now()) + Duration::from_secs_f64(n as f64 * 8.0 / (m * 1e6));
                            let wait = free_at.saturating_duration_since(Instant::now());
                            if wait > Duration::from_millis(2) {
                                std::thread::sleep(wait);
                            }
                        }
                        if to.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = to.shutdown(std::net::Shutdown::Both);
                });
            }
        }
    });
    port
}

// ------------------------------------------------------------------ viewer process

#[derive(Clone)]
struct Case {
    codec: &'static str,
    audio: bool,
    clip: bool,
}

impl Case {
    fn name(&self) -> String {
        let on = |b| if b { "on " } else { "off" };
        format!("{:<8} audio {} clip {}", self.codec, on(self.audio), on(self.clip))
    }
    fn host_args(&self) -> Vec<&'static str> {
        let mut v = vec!["--host"];
        for (on, flag) in [(self.audio, "--audio"), (self.clip, "--clip")] {
            if on {
                v.push(flag);
            }
        }
        v
    }
}

struct Measure {
    on: bool,
    lat: Vec<f64>,
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

fn run_case(exe: &std::path::Path, case: &Case, secs: u64, grab: &str) -> Result<String, String> {
    let mut cmd = Command::new(exe);
    cmd.args(case.host_args()).arg(if grab == "gdi" { "--gdi" } else { "" }).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = Kill(cmd.spawn().map_err(|e| e.to_string())?);
    let mut to_host = child.0.stdin.take().ok_or("no stdin")?;
    let from_host = child.0.stdout.take().ok_or("no stdout")?;
    let (line_tx, lines) = crossbeam_channel::unbounded::<String>();
    std::thread::spawn(move || {
        for l in BufReader::new(from_host).lines().map_while(Result::ok) {
            if line_tx.send(l).is_err() {
                break;
            }
        }
    });
    let ready = lines.recv_timeout(Duration::from_secs(30)).map_err(|_| "host didn't start")?;
    let parts: Vec<&str> = ready.split_whitespace().collect();
    let (port, id) = (parts.get(1).and_then(|p| p.parse::<u16>().ok()).ok_or("bad READY")?, parts.get(2).ok_or("bad READY")?.to_string());

    let viewer = common::start_node("VIEWER");
    let port = std::env::var("LINK").ok().and_then(|v| v.parse::<f64>().ok()).map_or(port, |mbit| slow_link(port, mbit));
    let target = SendTarget { device_id: id, addr: SocketAddr::new(common::LOCAL, port) };
    let codecs: Vec<String> = match case.codec {
        "h264" => vec!["h264".into()],
        "pyrowave" => vec!["pyrowave".into(), "h264".into()],
        _ => Vec::new(),
    };
    let mut req = RemoteRequest { control: true, v: remote::STREAM_VERSION, codecs, ..Default::default() };
    req.clip = case.clip; //v14
    let ch = viewer.node.open_remote(&target, &req.encode()).map_err(|e| format!("{e:?}"))?;
    let canvas = Arc::new(Mutex::new(Canvas::default()));
    {
        let mut c = canvas.lock().unwrap();
        c.audio_on = case.audio; //v14
        c.clipboard = case.clip.then(remote::system_clipboard); //v14
        c.clip_on = case.clip; //v14
    }
    let meas = Arc::new(Mutex::new(Measure { on: false, lat: Vec::new() }));
    let (events_tx, events) = crossbeam_channel::unbounded::<ViewerEvent>();
    {
        let (ch, canvas, meas) = (ch.clone(), canvas.clone(), meas.clone());
        std::thread::spawn(move || {
            let mut seen = 0u64;
            remote::run_viewer(ch, canvas.clone(), |ev| match ev {
                ViewerEvent::Frame { .. } => {
                    let now = now_ms16();
                    let (frames, marker) = {
                        let c = canvas.lock().unwrap();
                        (c.frames, read_marker(&c))
                    };
                    if frames != seen {
                        seen = frames;
                        let mut m = meas.lock().unwrap();
                        if m.on {
                            m.lat.push(f64::from(now.wrapping_sub(marker)));
                        }
                    }
                }
                other => drop(events_tx.send(other)),
            });
        });
    }
    loop {
        match events.recv_timeout(Duration::from_secs(20)) {
            Ok(ViewerEvent::Accepted { .. }) => break,
            Ok(ViewerEvent::Denied(r) | ViewerEvent::Ended(r) | ViewerEvent::Lost(r)) => return Err(format!("refused: {r}")),
            Ok(_) => {}
            Err(_) => return Err("the host didn't accept".into()),
        }
    }
    if grab == "dxgi" {
        // The first monitor on its own: the graphics card's own capture (with one monitor the app shows "all" = GDI).
        let _ = remote::send_screen(&ch, 0);
    }
    // Mouse moves all the time, like a hand on the mouse.
    let stop_input = Arc::new(AtomicBool::new(false));
    {
        let (ch, stop) = (ch.clone(), stop_input.clone());
        std::thread::spawn(move || {
            let mut n = 0f32;
            while !stop.load(Ordering::Relaxed) {
                n += 0.01;
                let _ = remote::send_input(&ch, &InputEvent::Move { x: 0.5 + 0.4 * n.sin(), y: 0.5 + 0.4 * (n * 0.7).cos() });
                std::thread::sleep(Duration::from_millis(8));
            }
        });
    }
    std::thread::sleep(Duration::from_secs(2));
    let (bytes0, cpu0, t0) = (bytes_of(&canvas.lock().unwrap()), process_cpu_ms(), Instant::now());
    meas.lock().unwrap().on = true;
    writeln!(to_host, "BEGIN").map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_secs(secs));
    writeln!(to_host, "END").map_err(|e| e.to_string())?;
    let wall = t0.elapsed().as_secs_f64();
    let (bytes1, cpu1) = (bytes_of(&canvas.lock().unwrap()), process_cpu_ms());
    let (chip, rtt) = {
        let c = canvas.lock().unwrap();
        (c.chip.clone(), rtt_of(&c))
    };
    let mut lat = {
        let mut m = meas.lock().unwrap();
        m.on = false;
        std::mem::take(&mut m.lat)
    };
    lat.sort_by(f64::total_cmp);
    let report = loop {
        match lines.recv_timeout(Duration::from_secs(10)) {
            Ok(l) if l.starts_with("REPORT") => break l,
            Ok(_) => {}
            Err(_) => return Err("no report from the host".into()),
        }
    };
    stop_input.store(true, Ordering::Relaxed);
    remote::send_bye(&ch);
    let kv: std::collections::HashMap<&str, f64> = report.split_whitespace().skip(1).filter_map(|p| p.split_once('=')).filter_map(|(k, v)| Some((k, v.parse().ok()?))).collect();
    let host_cpu = kv.get("cpu").copied().unwrap_or(f64::NAN);
    let mean = lat.iter().sum::<f64>() / lat.len().max(1) as f64;
    Ok(format!(
        "{}  {:<9} {:5.1} fps {:6.2} Mbit/s  lat mean {:5.1} p95 {:5.1} max {:5.1} ms  CPU host {:5.1}% viewer {:5.1}%  rtt {:4.1} ms",
        case.name(),
        chip,
        lat.len() as f64 / wall,
        (bytes1 - bytes0) as f64 * 8.0 / 1e6 / wall,
        mean,
        percentile(&lat, 0.95),
        lat.last().copied().unwrap_or(f64::NAN),
        host_cpu,
        (cpu1 - cpu0) / 10.0 / wall,
        rtt,
    ))
}

/// Put a picture on the clipboard (for the clipboard cases) and give back what was there, as a restorer.
fn clipboard_with_picture() -> Option<Box<dyn FnOnce()>> {
    let mut cb = arboard::Clipboard::new().ok()?;
    let before_text = cb.get_text().ok();
    let before_image = if before_text.is_none() { cb.get_image().ok().map(|i| i.to_owned_img()) } else { None };
    let (w, h) = (3840usize, 2160usize); // a screenshot of a big monitor
    let bytes: Vec<u8> = (0..w * h * 4).map(|i| ((i * 7 + i / 4096) & 0xFF) as u8).collect();
    cb.set_image(arboard::ImageData { width: w, height: h, bytes: bytes.into() }).ok()?;
    Some(Box::new(move || {
        let Ok(mut cb) = arboard::Clipboard::new() else { return };
        match (before_text, before_image) {
            (Some(t), _) => drop(cb.set_text(t)),
            (None, Some(i)) => drop(cb.set_image(i)),
            _ => drop(cb.clear()),
        }
    }))
}

fn main() {
    // Like the app: without this Windows scales coordinates and the graphics-card capture (DXGI) isn't used.
    platform::make_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--host") => return host(&args[1..]),
        Some("--anim") => return anim(),
        Some("--clip") => return clip_only(), //v14
        Some("--grab") => {
            let _anim = Kill(Command::new(std::env::current_exe().expect("exe")).arg("--anim").spawn().expect("anim"));
            std::thread::sleep(Duration::from_millis(1500));
            grab_only(false);
            grab_only(true);
            return;
        }
        _ => {}
    }
    let exe = std::env::current_exe().expect("exe");
    let secs: u64 = std::env::var("SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
    let grab = std::env::var("GRAB").unwrap_or_else(|_| "dxgi".into());
    let (sw, sh) = platform::screen_size();
    println!(
        "Screen {sw}x{sh}, {} monitor(s), {} threads, {secs} s per case, capture: {grab}, PyroWave: {}",
        platform::monitors().len(),
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        lancc::pyrowave::available()
    );
    let mut codecs = vec!["h264", "jpeg"];
    if lancc::pyrowave::available() {
        codecs.push("pyrowave");
    }
    let mut cases = Vec::new();
    for codec in codecs {
        let all = Case { codec, audio: true, clip: true };
        cases.push(all.clone());
        cases.push(Case { audio: false, ..all.clone() });
        cases.push(Case { clip: false, ..all });
    }
    let filter = args.first().cloned().unwrap_or_default();
    cases.retain(|c| c.name().contains(&filter));
    let _anim = Kill(Command::new(&exe).arg("--anim").spawn().expect("anim"));
    std::thread::sleep(Duration::from_millis(1500));
    // The clipboard cases look at a big picture on the clipboard (a screenshot just taken), put back afterwards.
    let restore = if std::env::var("CLIP").as_deref() == Ok("text") { None } else { cases.iter().any(|c| c.clip).then(clipboard_with_picture).flatten() };
    for case in &cases {
        match run_case(&exe, case, secs, &grab) {
            Ok(row) => println!("{row}"),
            Err(e) => println!("{}  FAILED: {e}", case.name()),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if let Some(restore) = restore {
        restore();
    }
}
