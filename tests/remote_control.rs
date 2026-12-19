//! Remote screen sharing between two nodes on 127.0.0.1: the request reaches the shared
//! PC, screen images flow to the viewer, mouse and keyboard flow back (recorded here,
//! never really applied), and either side can end the session.

mod common;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use crossbeam_channel::{Receiver, unbounded};
use lancc::audio;
use lancc::remote::{self, Area, Canvas, Clip, Clipboard, ClipboardMaker, Codec, CodecChoice, HostControl, InputEvent, MouseButton, RemoteRequest, ViewerEvent, WinInfo, WindowSystem};
use lancc::transport::{NodeEvent, RemoteChannel, SendTarget};

/// Connect a viewer to a host; returns (viewer side, host side, request as received).
fn connect(viewer: &TestNode, host: &TestNode, req: RemoteRequest) -> (RemoteChannel, RemoteChannel, RemoteRequest) {
    let target = SendTarget { device_id: host.identity.device_id.clone(), addr: host.addr };
    let v = viewer.node.open_remote(&target, &req.encode()).expect("open remote");
    let (from, h, text) = wait_for(&host.rx, 10, |ev| match ev {
        NodeEvent::RemoteRequest { from, channel, request, .. } => Some((from.device_id.clone(), channel.clone(), request.clone())),
        NodeEvent::Incoming { .. } => panic!("a remote request must not arrive as a chat message"),
        _ => None,
    });
    assert_eq!(from, viewer.identity.device_id, "the host knows who is asking");
    (v, h, RemoteRequest::parse(&text))
}

/// Run the viewer loop in a thread; its events arrive on the returned channel.
fn start_viewer(ch: RemoteChannel) -> (Receiver<ViewerEvent>, Arc<Mutex<Canvas>>) {
    start_viewer_with(ch, Canvas::default())
}

/// The same with a canvas set up first (sound and clipboard wishes).
fn start_viewer_with(ch: RemoteChannel, canvas: Canvas) -> (Receiver<ViewerEvent>, Arc<Mutex<Canvas>>) {
    let (tx, rx) = unbounded();
    let canvas = Arc::new(Mutex::new(canvas));
    let c = canvas.clone();
    thread::spawn(move || remote::run_viewer(ch, c, |ev| drop(tx.send(ev))));
    (rx, canvas)
}

/// A solid BGRA screen.
fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Vec<u8> {
    bgra.iter().copied().cycle().take((w * h * 4) as usize).collect()
}

/// A fake 320x200 screen: one small square moves every capture (like a mouse pointer).
fn fake_screen() -> impl FnMut(Option<(i32, i32, i32, i32)>, u32, &mut Vec<u8>) -> Option<(u32, u32, Option<bool>)> {
    let mut n = 0u32;
    move |_area, _max_w, out| {
        n += 1;
        *out = solid(320, 200, [200, 40, 10, 255]);
        let (x0, y0) = ((n * 13) % 300, (n * 7) % 180);
        for y in y0..y0 + 16 {
            for x in x0..x0 + 16 {
                let i = ((y * 320 + x) * 4) as usize;
                out[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        Some((320, 200, None))
    }
}

fn next_matching<T>(rx: &Receiver<ViewerEvent>, secs: u64, mut pick: impl FnMut(ViewerEvent) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let ev = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("timed out waiting for the host");
        if let Some(v) = pick(ev) {
            return v;
        }
    }
}

#[test]
fn view_and_control_session() {
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let (v, h, req) = connect(&viewer, &host, RemoteRequest { control: true, v: remote::STREAM_VERSION, ..Default::default() });
    assert!(req.control);
    assert_eq!(req.password, None);
    assert_eq!(req.v, remote::STREAM_VERSION);

    // The host allows it and starts sending its screen.
    let ctl = HostControl::with_monitors(
        true,
        (0, 0, 3840, 1080),
        vec![
            remote::Monitor { x: 0, y: 0, w: 1920, h: 1080, primary: true },
            remote::Monitor { x: 1920, y: 0, w: 1920, h: 1080, primary: false },
        ],
    );
    remote::accept(&h, true, &ctl).unwrap();
    let got: Arc<Mutex<Vec<InputEvent>>> = Arc::default();
    let sink = got.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(move |ev: &InputEvent| sink.lock().unwrap().push(ev.clone()));
    let host_ctl = ctl.clone();
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));

    let (events, canvas) = start_viewer(v.clone());
    let (control, w, hgt, mons, first) = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Accepted { control, screen_w, screen_h, monitors, screen, .. } => Some((control, screen_w, screen_h, monitors, screen)),
        _ => None,
    });
    assert!(control);
    assert_eq!((w, hgt), (3840, 1080));
    assert_eq!(mons.len(), 2);
    assert_eq!(first, 0, "the main monitor is shown first");
    for _ in 0..4 {
        next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));
    }
    {
        let c = canvas.lock().unwrap();
        assert_eq!((c.width, c.height), (320, 200), "small screens are sent at full size");
        assert!(c.frames >= 3);
        // BGRA [200,40,10] on the host is RGB (10,40,200) on the viewer (JPEG: close enough).
        let px = &c.rgba[(199 * 320 + 0) * 4..(199 * 320 + 0) * 4 + 4];
        assert!(px[0].abs_diff(10) < 16 && px[1].abs_diff(40) < 16 && px[2].abs_diff(200) < 16, "{px:?}");
        assert_eq!(px[3], 255);
    }

    // Mouse and keyboard reach the host, in order (positions on the shown monitor become
    // positions on the whole desktop).
    let sent = vec![
        InputEvent::Move { x: 0.5, y: 0.25 },
        InputEvent::Button { button: MouseButton::Left, down: true, ctrl: false, shift: false },
        InputEvent::Button { button: MouseButton::Left, down: false, ctrl: false, shift: false },
        InputEvent::Key { vk: 0x43, ctrl: true, shift: false, alt: false, win: false },
        InputEvent::Text { text: "Get-Service è".into() },
        InputEvent::Wheel { dy: -1.0, dx: 0.0 },
    ];
    for ev in &sent {
        remote::send_input(&v, ev).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while got.lock().unwrap().len() < sent.len() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let mut expected = sent.clone();
    expected[0] = InputEvent::Move { x: 0.25, y: 0.25 }; // middle of monitor 1 = a quarter of the desktop
    assert_eq!(*got.lock().unwrap(), expected);
    // The viewer switches to the second monitor: the same spot is now three quarters across.
    remote::send_screen(&v, 1).unwrap();
    thread::sleep(Duration::from_millis(200));
    remote::send_input(&v, &InputEvent::Move { x: 0.5, y: 0.25 }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while got.lock().unwrap().len() < sent.len() + 1 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(got.lock().unwrap().last(), Some(&InputEvent::Move { x: 0.75, y: 0.25 }));
    let sent: Vec<InputEvent> = got.lock().unwrap().clone();

    // The host pauses control: the viewer is told, and its input is ignored.
    ctl.control.store(false, Ordering::Relaxed);
    let on = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Control(on) => Some(on),
        _ => None,
    });
    assert!(!on);
    remote::send_input(&v, &InputEvent::Move { x: 0.1, y: 0.1 }).unwrap();
    thread::sleep(Duration::from_millis(400));
    assert_eq!(got.lock().unwrap().len(), sent.len(), "no input while control is paused");

    // Quality can change during the session; images keep coming.
    remote::send_quality(&v, 2, 60).unwrap();
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));

    // The viewer leaves: the host's session ends.
    remote::send_bye(&v);
    let reason = host_thread.join().unwrap();
    assert!(reason.contains("ended the session"), "{reason}");
}

#[test]
fn host_can_say_no() {
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let (v, h, req) = connect(&viewer, &host, RemoteRequest { control: false, ..Default::default() });
    assert!(!req.control);
    let (events, _) = start_viewer(v);
    remote::deny(&h, "The person at that computer said no.");
    let why = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Denied(r) => Some(r),
        _ => None,
    });
    assert_eq!(why, "The person at that computer said no.");
}

#[test]
fn host_can_stop_sharing() {
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let (v, h, req) = connect(&viewer, &host, RemoteRequest { control: false, password: Some("secret pw".into()), code: Some("123456".into()), v: 2, ..Default::default() });
    assert_eq!(req.password.as_deref(), Some("secret pw"), "the password travels inside the encrypted channel");
    assert_eq!(req.code.as_deref(), Some("123456"), "and so does the authenticator code");
    let ctl = HostControl::new(false);
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| panic!("view only: no input expected"));
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
    let (events, _) = start_viewer(v.clone());
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));
    // Input sent while view-only is ignored by the host.
    remote::send_input(&v, &InputEvent::Text { text: "nope".into() }).unwrap();
    thread::sleep(Duration::from_millis(200));
    ctl.stop.store(true, Ordering::Relaxed);
    let why = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Ended(r) => Some(r),
        _ => None,
    });
    assert!(why.contains("stopped"), "{why}");
    assert_eq!(host_thread.join().unwrap(), "You stopped sharing your screen.");
}

#[test]
fn only_changed_parts_are_sent_and_large_screens_scaled() {
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: 2, ..Default::default() });
    let ctl = HostControl::new(false);
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    // The host's grabber scales to the width it's asked for (like the real one does).
    let mut n = 0u32;
    let screen = move |_area: Option<(i32, i32, i32, i32)>, max_w: u32, out: &mut Vec<u8>| {
        n += 1;
        let (w, h) = (max_w.min(3840), max_w.min(3840) * 9 / 16);
        *out = solid(w, h, [10, 120, 60, 255]);
        // After a moment, a small change near the bottom right (one tile).
        if n > 20 {
            let i = (((h - 10) * w + (w - 10)) * 4) as usize;
            out[i..i + 4].copy_from_slice(&[0, 0, 255, 255]);
        }
        Some((w, h, None))
    };
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, screen, inject));
    let (events, canvas) = start_viewer(v);
    let (max_w, _, _) = remote::quality_preset(1);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut saw_partial = false;
    while Instant::now() < deadline && !saw_partial {
        let _ = events.recv_timeout(Duration::from_secs(5));
        let mut c = canvas.lock().unwrap();
        if c.width > 0 {
            assert_eq!((c.width, c.height), (max_w, max_w * 9 / 16), "balanced quality, aspect ratio kept");
        }
        if !c.resized && !c.dirty.is_empty() {
            assert!(c.dirty.iter().all(|r| r.w <= 64 && r.h <= 64), "only the changed tile: {:?}", c.dirty);
            saw_partial = true;
        }
        c.resized = false;
        c.dirty.clear();
    }
    assert!(saw_partial, "a small change arrives as a small piece");
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
}

#[test]
fn nothing_is_sent_while_the_graphics_card_reports_no_change() {
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: 2, ..Default::default() });
    let ctl = HostControl::new(false);
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    // Like DXGI: the first picture, then "unchanged" every time.
    let mut first = true;
    let screen = move |_area: Option<(i32, i32, i32, i32)>, _max_w: u32, out: &mut Vec<u8>| {
        *out = solid(320, 200, [1, 2, 3, 255]);
        let changed = std::mem::take(&mut first);
        Some((320, 200, Some(changed)))
    };
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, screen, inject));
    let (events, canvas) = start_viewer(v);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));
    // For a second (well below the 2 s keep-alive) no more pictures arrive.
    thread::sleep(Duration::from_millis(1000));
    assert_eq!(canvas.lock().unwrap().frames, 1, "an unchanged screen sends nothing");
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
}

#[test]
fn the_session_stays_alive_while_no_picture_can_be_taken() {
    // Like a UAC prompt or the lock screen on the shared PC: one picture, then nothing can be
    // captured. The host must keep saying "I'm here" so the viewer doesn't give up.
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: 2, ..Default::default() });
    let ctl = HostControl::new(false);
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    let mut first = true;
    let screen = move |_area: Option<(i32, i32, i32, i32)>, _max_w: u32, out: &mut Vec<u8>| {
        if std::mem::take(&mut first) {
            *out = solid(320, 200, [9, 9, 9, 255]);
            Some((320, 200, None))
        } else {
            None
        }
    };
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, screen, inject));
    let (events, _) = start_viewer(v);
    let mut messages = 0;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        match events.recv_timeout(Duration::from_millis(500)) {
            Ok(ViewerEvent::Frame { .. }) => messages += 1,
            Ok(ViewerEvent::Ended(why) | ViewerEvent::Lost(why)) => panic!("the session ended: {why}"),
            _ => {}
        }
    }
    assert!(messages >= 3, "the first picture and keep-alives every 2 s, got {messages}");
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
}

type Session = (RemoteChannel, Receiver<ViewerEvent>, Arc<Mutex<Canvas>>, HostControl, thread::JoinHandle<String>);

/// Start a host that sends the 320x200 fake screen, with video allowed or not (like the app does
/// from the request and its setting). Returns the viewer side, its events and canvas, the host's
/// switches and thread.
fn start_video_session(advertise: bool, allow: bool) -> Session {
    let codecs = if advertise { vec!["h264".to_string()] } else { Vec::new() };
    start_codec_session(codecs, false, allow)
}

/// The same with the formats the viewer advertises, and whether the host allows PyroWave / H.264.
fn start_codec_session(codecs: Vec<String>, pyro_allowed: bool, video_allowed: bool) -> Session {
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let (v, h, req) = connect(&viewer, &host, RemoteRequest { v: remote::STREAM_VERSION, codecs: codecs.clone(), ..Default::default() });
    assert_eq!(req.wants_h264(), codecs.iter().any(|c| c == "h264"));
    assert_eq!(req.wants_pyrowave(), codecs.iter().any(|c| c == "pyrowave"));
    let ctl = HostControl::new(false);
    ctl.video.store(req.wants_h264() && video_allowed, Ordering::Relaxed);
    ctl.pyrowave.store(req.wants_pyrowave() && pyro_allowed, Ordering::Relaxed);
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
    let (events, canvas) = start_viewer(v.clone());
    // Keep both nodes alive for the length of the session.
    std::mem::forget((host, viewer));
    (v, events, canvas, ctl, host_thread)
}

/// Wait for `n` more pictures, then check the canvas shows the host's colour (RGB 10,40,200).
fn expect_picture(events: &Receiver<ViewerEvent>, canvas: &Mutex<Canvas>, n: usize) {
    for _ in 0..n {
        next_matching(events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));
    }
    let c = canvas.lock().unwrap();
    assert_eq!((c.width, c.height), (320, 200));
    let i = (199 * 320) * 4;
    let px = &c.rgba[i..i + 4];
    assert!(px[0].abs_diff(10) < 24 && px[1].abs_diff(40) < 24 && px[2].abs_diff(200) < 24, "{px:?}");
}

#[test]
fn video_is_used_when_both_sides_can() {
    use lancc::video::{H264Decoder, H264Encoder};
    if H264Encoder::new(320, 200, 30, 2000).is_err() || H264Decoder::new().is_err() {
        println!("NOTE: no H.264 encoder/decoder on this PC, video test skipped");
        return;
    }
    let (v, events, canvas, ctl, host_thread) = start_video_session(true, true);
    expect_picture(&events, &canvas, 12);
    let label = canvas.lock().unwrap().codec.clone();
    assert!(label.starts_with("H.264 · "), "the viewer is told how pictures arrive: {label:?}");
    println!("viewer shows: {label}");

    // The viewer can't decode: it asks for JPEG, the host switches and goes on with whole JPEG pictures.
    v.send_msg(b'J', b"{}", &[]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !canvas.lock().unwrap().codec.is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(canvas.lock().unwrap().codec.is_empty(), "back to JPEG");
    assert!(!ctl.video.load(Ordering::Relaxed));
    expect_picture(&events, &canvas, 6);
    remote::send_bye(&v);
    host_thread.join().unwrap();
}

#[test]
fn jpeg_when_the_viewer_does_not_advertise_video() {
    let (v, events, canvas, ctl, host_thread) = start_video_session(false, true);
    expect_picture(&events, &canvas, 5);
    assert!(canvas.lock().unwrap().codec.is_empty(), "no video: JPEG pictures");
    assert!(!ctl.video.load(Ordering::Relaxed));
    remote::send_bye(&v);
    host_thread.join().unwrap();
}

#[test]
fn jpeg_when_the_host_setting_is_off() {
    let (v, events, canvas, _, host_thread) = start_video_session(true, false);
    expect_picture(&events, &canvas, 5);
    assert!(canvas.lock().unwrap().codec.is_empty());
    remote::send_bye(&v);
    host_thread.join().unwrap();
}

/// Wait (up to 10 s) until the viewer's canvas shows this codec.
fn wait_for_codec(canvas: &Mutex<Canvas>, kind: Codec) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while canvas.lock().unwrap().kind != kind && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let c = canvas.lock().unwrap();
    assert_eq!(c.kind, kind, "the viewer was told {:?} ({:?})", c.kind, c.chip);
}

#[test]
fn pyrowave_is_used_when_both_sides_can_and_the_viewer_can_choose() {
    use lancc::video::{H264Decoder, H264Encoder};
    if !lancc::pyrowave::available() {
        println!("NOTE: no PyroWave (Vulkan graphics) on this PC, PyroWave test skipped");
        return;
    }
    let video_ok = H264Encoder::new(320, 200, 30, 2000).is_ok() && H264Decoder::new().is_ok();
    let (v, events, canvas, ctl, host_thread) = start_codec_session(vec!["pyrowave".into(), "h264".into()], true, video_ok);
    // The host's own preference (Auto): PyroWave when both PCs can.
    expect_picture(&events, &canvas, 8);
    {
        let c = canvas.lock().unwrap();
        assert_eq!((c.kind, c.chip.as_str()), (Codec::PyroWave, "PyroWave"));
        assert!(c.codec.starts_with("PyroWave"), "{:?}", c.codec);
        let mut offered = c.host_codecs.clone();
        offered.sort();
        assert_eq!(offered, if video_ok { vec!["h264", "pyrowave"] } else { vec!["pyrowave"] }, "what the codec menu can offer");
    }
    // The viewer picks JPEG, then Auto again, then (when this PC has it) H.264.
    remote::send_codec_choice(&v, CodecChoice::Jpeg).unwrap();
    wait_for_codec(&canvas, Codec::Jpeg);
    assert_eq!(canvas.lock().unwrap().chip, "JPEG");
    expect_picture(&events, &canvas, 4);
    remote::send_codec_choice(&v, CodecChoice::Auto).unwrap();
    wait_for_codec(&canvas, Codec::PyroWave);
    expect_picture(&events, &canvas, 4);
    if video_ok {
        remote::send_codec_choice(&v, CodecChoice::H264).unwrap();
        wait_for_codec(&canvas, Codec::H264);
        let chip = canvas.lock().unwrap().chip.clone();
        assert!(chip.starts_with("H.264 · "), "{chip:?}");
        expect_picture(&events, &canvas, 8);
        remote::send_codec_choice(&v, CodecChoice::PyroWave).unwrap();
        wait_for_codec(&canvas, Codec::PyroWave);
        expect_picture(&events, &canvas, 4);
    }
    // The viewer can't decode PyroWave: the host moves on (H.264 when it works, else JPEG) and stays there.
    v.send_msg(b'R', b"{}", &[]).unwrap();
    wait_for_codec(&canvas, if video_ok { Codec::H264 } else { Codec::Jpeg });
    assert!(!ctl.pyrowave.load(Ordering::Relaxed));
    expect_picture(&events, &canvas, 6);
    remote::send_bye(&v);
    host_thread.join().unwrap();
}

#[test]
fn no_pyrowave_when_the_viewer_does_not_advertise_it() {
    use lancc::video::{H264Decoder, H264Encoder};
    // No formats at all: JPEG, whatever the host allows.
    let (v, events, canvas, ctl, host_thread) = start_codec_session(Vec::new(), true, true);
    expect_picture(&events, &canvas, 5);
    assert_eq!(canvas.lock().unwrap().kind, Codec::Jpeg);
    assert!(!ctl.pyrowave.load(Ordering::Relaxed) && !ctl.video.load(Ordering::Relaxed));
    assert!(canvas.lock().unwrap().host_codecs.is_empty(), "nothing to choose from");
    remote::send_bye(&v);
    host_thread.join().unwrap();
    // H.264 only: never PyroWave, even when the host allows it.
    let (v, events, canvas, ctl, host_thread) = start_codec_session(vec!["h264".into()], true, true);
    expect_picture(&events, &canvas, 8);
    let want = if H264Encoder::new(320, 200, 30, 2000).is_ok() && H264Decoder::new().is_ok() { Codec::H264 } else { Codec::Jpeg };
    assert_eq!(canvas.lock().unwrap().kind, want);
    assert!(!ctl.pyrowave.load(Ordering::Relaxed));
    remote::send_bye(&v);
    host_thread.join().unwrap();
    // The viewer wants PyroWave but the host doesn't allow it (its setting is off): JPEG or H.264.
    let (v, events, canvas, _, host_thread) = start_codec_session(vec!["pyrowave".into()], false, true);
    expect_picture(&events, &canvas, 5);
    assert_eq!(canvas.lock().unwrap().kind, Codec::Jpeg);
    remote::send_codec_choice(&v, CodecChoice::PyroWave).unwrap(); // the host can't: it stays as it is
    expect_picture(&events, &canvas, 5);
    assert_eq!(canvas.lock().unwrap().kind, Codec::Jpeg);
    remote::send_bye(&v);
    host_thread.join().unwrap();
}

#[test]
fn old_requests_without_codecs_still_parse() {
    let old = RemoteRequest::parse(r#"{"control":true,"password":null,"code":null,"v":2}"#);
    assert!(old.control && old.v == 2 && old.codecs.is_empty() && !old.wants_h264());
    let new = RemoteRequest::parse(&RemoteRequest { codecs: vec!["h264".into()], ..Default::default() }.encode());
    assert!(new.wants_h264() && !new.wants_pyrowave());
    assert!(!RemoteRequest::default().encode().contains("codecs"), "older hosts get exactly what they got before");
    // A request with PyroWave (and an unknown future format) parses; an old host still finds its "h264".
    let both = RemoteRequest::parse(r#"{"control":false,"v":2,"codecs":["pyrowave","h264","av1"]}"#);
    assert!(both.wants_pyrowave() && both.wants_h264());
    assert!(!old.wants_pyrowave());
}

/// What the host does with one request: the master password and two-step code are checked by
/// `remote::admit` (as the app does), then it lets the viewer in or says no.
fn host_decides(host: &TestNode, viewer: &TestNode, req: RemoteRequest, hash: &str, totp: &str, now: u64) -> ViewerEvent {
    let (v, h, got) = connect(viewer, host, req);
    match remote::admit(&got, false, hash, totp, now, None) {
        remote::Admission::Allow { .. } => {
            let ctl = HostControl::new(got.control);
            remote::accept(&h, got.control, &ctl).unwrap();
            let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
            let host_ctl = ctl.clone();
            thread::spawn(move || {
                remote::run_host(h, host_ctl, fake_screen(), inject);
            });
            let (events, _) = start_viewer(v);
            let first = next_matching(&events, 10, |ev| Some(ev));
            ctl.stop.store(true, Ordering::Relaxed);
            first
        }
        remote::Admission::Refuse { reason, .. } => {
            remote::deny(&h, reason);
            let (events, _) = start_viewer(v);
            next_matching(&events, 10, |ev| Some(ev))
        }
        remote::Admission::Ask => panic!("a request with a password must not ask the person"),
    }
}

#[test]
fn master_password_and_two_step_code_over_the_wire() {
    let host = start_node("HOST");
    let viewer = start_node("VIEWER");
    let secret = lancc::totp::new_secret();
    let totp = lancc::totp::base32_encode(&secret);
    let hash = remote::hash_password("correct horse");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let code = lancc::totp::totp_at(&secret, now);
    let req = |pw: &str, code: Option<&str>| RemoteRequest {
        control: true,
        password: Some(pw.into()),
        code: code.map(Into::into),
        v: remote::STREAM_VERSION,
        codecs: RemoteRequest::my_codecs(),
        clip: false,
        app: false,
    };
    // Password + current code: let in.
    let ev = host_decides(&host, &viewer, req("correct horse", Some(&code)), &hash, &totp, now);
    assert!(matches!(ev, ViewerEvent::Accepted { control: true, .. }), "{ev:?}");
    // Wrong code, missing code, wrong password: refused, each with its own reason.
    let wrong = if code == "000000" { "000001" } else { "000000" };
    match host_decides(&host, &viewer, req("correct horse", Some(wrong)), &hash, &totp, now) {
        ViewerEvent::Denied(r) => assert!(r.contains("authenticator code"), "{r}"),
        other => panic!("{other:?}"),
    }
    match host_decides(&host, &viewer, req("correct horse", None), &hash, &totp, now) {
        ViewerEvent::Denied(r) => assert!(r.contains("two-step"), "{r}"),
        other => panic!("{other:?}"),
    }
    match host_decides(&host, &viewer, req("wrong", Some(&code)), &hash, &totp, now) {
        ViewerEvent::Denied(r) => assert_eq!(r, "Wrong master password."),
        other => panic!("{other:?}"),
    }
    // A v1.0.x viewer (no `codecs`) is understood, and a v1.0.x host reads our request: it just ignores `codecs`.
    let old = RemoteRequest::parse(&format!(r#"{{"control":true,"password":"correct horse","code":"{code}","v":2}}"#));
    assert!(matches!(remote::admit(&old, false, &hash, &totp, now, None), remote::Admission::Allow { .. }));
    #[derive(serde::Deserialize)]
    struct OldRequest {
        control: bool,
        password: Option<String>,
        code: Option<String>,
        v: u32,
    }
    let seen: OldRequest = serde_json::from_str(&req("correct horse", Some(&code)).encode()).unwrap();
    assert!(seen.control && seen.password.as_deref() == Some("correct horse") && seen.code.as_deref() == Some(code.as_str()) && seen.v == 2);
}

// ------------------------------------------------------------ sound and clipboard

type Raw = (u8, Vec<u8>, Vec<u8>);

/// Every message the host sends, read on a thread (a read with a time limit could lose half a message).
fn raw_messages(ch: RemoteChannel) -> Receiver<Raw> {
    let (tx, rx) = unbounded();
    thread::spawn(move || {
        while let Ok(m) = ch.recv_msg() {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    rx
}

/// The (JSON, data) of the next message with this tag within `ms`; None = none came.
fn next_tagged(rx: &Receiver<Raw>, tag: u8, ms: u64) -> Option<(Vec<u8>, Vec<u8>)> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while let Ok((t, json, data)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if t == tag {
            return Some((json, data));
        }
    }
    None
}

fn wait_until(secs: u64, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// The sound the fake source plays: one rising ramp per packet.
fn ramp() -> Vec<i16> {
    (0..audio::PACKET_SAMPLES as i32).map(|i| (i * 13 - 12_000) as i16).collect()
}

/// Dropping it ends the fake capture.
struct StopCapture(Arc<AtomicBool>);

impl Drop for StopCapture {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// A fake sound source: a packet every 20 ms while it runs (`running`), counting its starts.
fn fake_audio(running: Arc<AtomicBool>, starts: Arc<AtomicUsize>) -> audio::Source {
    Arc::new(move |mut on_packet, _pid| {
        starts.fetch_add(1, Ordering::Relaxed);
        running.store(true, Ordering::Relaxed);
        let alive = running.clone();
        thread::spawn(move || {
            while alive.load(Ordering::Relaxed) {
                on_packet(ramp());
                thread::sleep(Duration::from_millis(20));
            }
        });
        Ok(Box::new(StopCapture(running.clone())) as Box<dyn Send>)
    })
}

/// A host (view only) with this sound source, and the viewer's raw end of the session.
fn start_sound_host(source: Option<audio::Source>) -> (RemoteChannel, Receiver<Raw>, HostControl, thread::JoinHandle<String>) {
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: remote::STREAM_VERSION, ..Default::default() });
    let mut ctl = HostControl::new(false);
    ctl.audio = source;
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
    std::mem::forget((host, viewer));
    let rx = raw_messages(v.clone());
    (v, rx, ctl, host_thread)
}

#[test]
fn sound_packets_round_trip() {
    let pcm = ramp();
    let bytes = audio::encode_packet(&pcm);
    assert_eq!(bytes.len(), audio::PACKET_SAMPLES * 2, "20 ms of 48 kHz stereo 16-bit");
    assert_eq!(audio::decode_packet(&bytes), Some(pcm));
    assert_eq!(audio::decode_packet(&bytes[..bytes.len() - 1]), None, "half a sample");
    assert_eq!(audio::decode_packet(&[]), None);
}

#[test]
fn sound_is_sent_only_when_the_viewer_asks() {
    let (running, starts) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (v, rx, ctl, host_thread) = start_sound_host(Some(fake_audio(running.clone(), starts.clone())));
    let (accepted, _) = next_tagged(&rx, b'A', 10_000).expect("accepted");
    assert!(String::from_utf8_lossy(&accepted).contains(r#""audio":true"#), "the host says it can send sound");
    // A viewer that doesn't ask hears nothing, and nothing is even captured.
    assert!(next_tagged(&rx, b'M', 1_500).is_none(), "no sound without a request");
    assert_eq!(starts.load(Ordering::Relaxed), 0);
    // Asked: whole packets arrive, as the source made them.
    remote::send_listen(&v, true).unwrap();
    let (json, data) = next_tagged(&rx, b'M', 5_000).expect("sound after the request");
    let head: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!((head["rate"].as_u64(), head["ch"].as_u64()), (Some(48_000), Some(2)));
    assert_eq!(audio::decode_packet(&data), Some(ramp()));
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    // Asked to stop: the capture ends and the packets stop (those already on the way may still arrive).
    remote::send_listen(&v, false).unwrap();
    assert!(wait_until(5, || !running.load(Ordering::Relaxed)), "the capture ended");
    thread::sleep(Duration::from_millis(300));
    while rx.try_recv().is_ok() {}
    assert!(next_tagged(&rx, b'M', 600).is_none(), "no more sound");
    // And again on request.
    remote::send_listen(&v, true).unwrap();
    assert!(next_tagged(&rx, b'M', 5_000).is_some());
    assert_eq!(starts.load(Ordering::Relaxed), 2);
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
    assert!(wait_until(5, || !running.load(Ordering::Relaxed)), "the capture ends with the session");
}

#[test]
fn a_host_without_sound_says_so_and_sends_none() {
    // No source at all: the host doesn't offer sound, and a request for it is ignored.
    let (v, rx, ctl, host_thread) = start_sound_host(None);
    let (accepted, _) = next_tagged(&rx, b'A', 10_000).expect("accepted");
    assert!(!String::from_utf8_lossy(&accepted).contains("audio"));
    remote::send_listen(&v, true).unwrap();
    assert!(next_tagged(&rx, b'M', 1_000).is_none());
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
    // A source that can't start (no sound card): the viewer is told and the session goes on.
    let failing: audio::Source = Arc::new(|_, _| Err("no sound output on this PC".to_string()));
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: remote::STREAM_VERSION, ..Default::default() });
    let mut ctl = HostControl::new(false);
    ctl.audio = Some(failing);
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
    let (events, canvas) = start_viewer_with(v.clone(), Canvas { audio_on: true, ..Default::default() }); // asks for sound by itself
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Accepted { .. }).then_some(()));
    assert!(wait_until(10, || !canvas.lock().unwrap().host_audio), "the viewer learns there is no sound from that PC");
    expect_picture(&events, &canvas, 3);
    remote::send_bye(&v);
    host_thread.join().unwrap();
    drop((host, viewer));
}

/// A clipboard in memory: `copy` is the person copying, `sets` counts what the session wrote, `looks` what it read.
/// Like Windows it knows whether it changed since this handle last read it (`version` counts every change).
#[derive(Clone, Default)]
struct FakeClipboard {
    content: Arc<Mutex<Option<Clip>>>,
    sets: Arc<AtomicUsize>,
    looks: Arc<AtomicUsize>,
    version: Arc<AtomicUsize>,
    seen: usize,
}

impl Clipboard for FakeClipboard {
    fn get(&mut self) -> Option<Clip> {
        self.looks.fetch_add(1, Ordering::Relaxed);
        self.seen = self.version.load(Ordering::Relaxed);
        self.content.lock().unwrap().clone()
    }
    fn set(&mut self, clip: Clip) {
        self.sets.fetch_add(1, Ordering::Relaxed);
        self.version.fetch_add(1, Ordering::Relaxed);
        *self.content.lock().unwrap() = Some(clip);
    }
    fn changed(&mut self) -> bool {
        self.version.load(Ordering::Relaxed) != self.seen
    }
}

impl FakeClipboard {
    fn maker(&self) -> ClipboardMaker {
        let me = self.clone();
        Arc::new(move || Some(Box::new(me.clone()) as Box<dyn Clipboard>))
    }
    fn copy(&self, clip: Clip) {
        self.version.fetch_add(1, Ordering::Relaxed);
        *self.content.lock().unwrap() = Some(clip);
    }
    fn looks(&self) -> usize {
        self.looks.load(Ordering::Relaxed)
    }
    fn holds(&self) -> Option<Clip> {
        self.content.lock().unwrap().clone()
    }
    fn sets(&self) -> usize {
        self.sets.load(Ordering::Relaxed)
    }
}

#[test]
fn clipboards_follow_each_other_while_the_viewer_controls_the_pc() {
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, req) = connect(&viewer, &host, RemoteRequest { control: true, clip: true, v: remote::STREAM_VERSION, ..Default::default() });
    assert!(req.clip, "the viewer says it can share its clipboard");
    let (host_clip, viewer_clip) = (FakeClipboard::default(), FakeClipboard::default());
    host_clip.copy(Clip::Text("from before the session".into()));
    let mut ctl = HostControl::new(true);
    ctl.clipboard = req.clip.then(|| host_clip.maker());
    remote::accept(&h, true, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
    let canvas = Canvas { clipboard: Some(viewer_clip.maker()), clip_on: true, ..Default::default() };
    let (events, _) = start_viewer_with(v.clone(), canvas);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Accepted { .. }).then_some(()));
    thread::sleep(Duration::from_millis(1_200));
    assert_eq!(viewer_clip.holds(), None, "what was copied before the session is not shared");

    // Viewer to host, then host to viewer.
    viewer_clip.copy(Clip::Text("from the viewer è".into()));
    assert!(wait_until(5, || host_clip.holds() == Some(Clip::Text("from the viewer è".into()))), "text reaches the host");
    host_clip.copy(Clip::Text("from the host".into()));
    assert!(wait_until(5, || viewer_clip.holds() == Some(Clip::Text("from the host".into()))), "text reaches the viewer");
    // A picture goes through as well.
    let pic = Clip::Image { w: 3, h: 2, rgba: (0..24).map(|i| i * 10).collect() };
    viewer_clip.copy(pic.clone());
    assert!(wait_until(5, || host_clip.holds() == Some(pic.clone())), "the picture reaches the host");
    // Nothing bounces back and forth: the host was written twice, the viewer once.
    thread::sleep(Duration::from_millis(1_500));
    assert_eq!((host_clip.sets(), viewer_clip.sets()), (2, 1));
    // A clipboard that hasn't changed isn't read again (a screenshot on it costs ~40 ms a look, twice a second, on each PC).
    let looks = (host_clip.looks(), viewer_clip.looks());
    thread::sleep(Duration::from_millis(1_500));
    assert_eq!((host_clip.looks(), viewer_clip.looks()), looks);

    // While the host has paused control, nothing comes in, and what its person copies then isn't sent later.
    ctl.control.store(false, Ordering::Relaxed);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Control(false)).then_some(()));
    viewer_clip.copy(Clip::Text("while paused".into()));
    host_clip.copy(Clip::Text("private, copied while paused".into()));
    thread::sleep(Duration::from_millis(1_500));
    assert_eq!(host_clip.holds(), Some(Clip::Text("private, copied while paused".into())));
    ctl.control.store(true, Ordering::Relaxed);
    thread::sleep(Duration::from_millis(1_500));
    assert_eq!(viewer_clip.holds(), Some(Clip::Text("while paused".into())), "nothing from the pause arrives later");

    // Stopped: no more changes (the host's end stops at once).
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
    let before = (host_clip.sets(), viewer_clip.sets());
    viewer_clip.copy(Clip::Text("after the end".into()));
    thread::sleep(Duration::from_millis(1_200));
    assert_eq!((host_clip.sets(), viewer_clip.sets()), before);
    drop((host, viewer));
}

#[test]
fn clipboards_are_not_shared_unless_the_host_offers_it() {
    // A host with no clipboard to share (an old one, or the viewer didn't ask) doesn't offer it and ignores the viewer's.
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { control: true, v: remote::STREAM_VERSION, ..Default::default() });
    let (host_clip, viewer_clip) = (FakeClipboard::default(), FakeClipboard::default());
    let ctl = HostControl::new(true); // no `clipboard`
    remote::accept(&h, true, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
    let canvas = Canvas { clipboard: Some(viewer_clip.maker()), clip_on: true, ..Default::default() };
    let (events, canvas) = start_viewer_with(v.clone(), canvas);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Accepted { .. }).then_some(()));
    assert!(!canvas.lock().unwrap().host_clip);
    viewer_clip.copy(Clip::Text("stays here".into()));
    v.send_msg(b'Y', br#"{"kind":"text"}"#, b"sent anyway").unwrap();
    thread::sleep(Duration::from_millis(1_200));
    assert_eq!((host_clip.holds(), host_clip.sets()), (None, 0));
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
    drop((host, viewer));
}

// ------------------------------------------------- data saver, rate, ping, input checks, reconnecting

/// The host's side of a session with a view-only host that records what reaches `inject`; the screen is
/// as wide as the host is asked for (like the real grabber). Returns the viewer's end, its events and canvas.
fn start_scaled_session(inject: Arc<dyn Fn(&InputEvent) + Send + Sync>, control: bool) -> Session {
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { control, v: remote::STREAM_VERSION, ..Default::default() });
    let ctl = HostControl::new(control);
    remote::accept(&h, control, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let screen = move |_area: Option<(i32, i32, i32, i32)>, max_w: u32, out: &mut Vec<u8>| {
        let (w, h) = (max_w.min(3840), max_w.min(3840) * 9 / 16);
        *out = solid(w, h, [10, 120, 60, 255]);
        Some((w, h, None))
    };
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, screen, inject));
    let (events, canvas) = start_viewer(v.clone());
    std::mem::forget((host, viewer));
    (v, events, canvas, ctl, host_thread)
}

#[test]
fn data_saver_sends_smaller_pictures_and_an_older_host_reads_balanced() {
    let (v, events, canvas, _ctl, host_thread) = start_scaled_session(Arc::new(|_: &InputEvent| {}), false);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));
    assert_eq!(canvas.lock().unwrap().width, remote::MAX_WIDTH, "balanced: the screen's own width");
    // Data saver: 30 fps at most, nothing wider than 1920 (the host follows at once).
    assert_eq!(remote::quality_preset(remote::DATA_SAVER), (1920, 30, 50));
    assert!(remote::video_kbps(remote::DATA_SAVER) < remote::video_kbps(0), "the lowest video rate of all presets");
    remote::send_quality(&v, remote::DATA_SAVER, 30).unwrap();
    assert!(wait_until(10, || canvas.lock().unwrap().width == 1920), "pictures are 1920 wide in Data saver");
    // Back to Sharp: the full width again.
    remote::send_quality(&v, 2, 60).unwrap();
    assert!(wait_until(10, || canvas.lock().unwrap().width == remote::MAX_WIDTH));
    remote::send_bye(&v);
    host_thread.join().unwrap();
}

#[test]
fn an_older_host_ignores_what_it_does_not_know_and_uses_balanced() {
    // What an older host (before Data saver) reads from the viewer's quality message.
    #[derive(serde::Deserialize)]
    struct OldQuality {
        level: u8,
    }
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: remote::STREAM_VERSION, ..Default::default() });
    remote::send_quality(&v, remote::DATA_SAVER, 30).unwrap();
    let (tag, json, _) = h.recv_msg().unwrap();
    assert_eq!(tag, b'Q');
    let old: OldQuality = serde_json::from_slice(&json).unwrap();
    assert_eq!(old.level, 1, "Balanced, not Sharp: {}", String::from_utf8_lossy(&json));
    assert!(String::from_utf8_lossy(&json).contains(r#""saver":true"#), "a new host knows what it means");
    // The ordinary presets read the same on both.
    remote::send_quality(&v, 2, 60).unwrap();
    let (_, json, _) = h.recv_msg().unwrap();
    assert_eq!(serde_json::from_slice::<OldQuality>(&json).unwrap().level, 2);
    assert!(!String::from_utf8_lossy(&json).contains("saver"));
    // An extra mouse button is a word an older host doesn't know: its event is simply not understood there.
    let back = serde_json::to_string(&InputEvent::Button { button: MouseButton::Back, down: true, ctrl: false, shift: false }).unwrap();
    assert!(back.contains(r#""button":"back""#), "{back}");
}

#[test]
fn the_viewers_frame_rate_limit_is_followed() {
    // A fake screen that counts how often the host looks at it: 60 fps allowed, then 30.
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: remote::STREAM_VERSION, ..Default::default() });
    let ctl = HostControl::new(false);
    remote::accept(&h, false, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let looks = Arc::new(AtomicUsize::new(0));
    let n = looks.clone();
    let screen = move |_area: Option<(i32, i32, i32, i32)>, _max_w: u32, out: &mut Vec<u8>| {
        n.fetch_add(1, Ordering::Relaxed);
        *out = solid(64, 64, [1, 2, 3, 255]);
        Some((64, 64, Some(false))) // the card says "unchanged": nothing is sent, only the pacing shows
    };
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, screen, Arc::new(|_: &InputEvent| {})));
    let (events, _) = start_viewer(v.clone());
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Accepted { .. }).then_some(()));
    let rate = |secs: f64| {
        let before = looks.load(Ordering::Relaxed);
        thread::sleep(Duration::from_secs_f64(secs));
        (looks.load(Ordering::Relaxed) - before) as f64 / secs
    };
    let fast = rate(1.0);
    remote::send_quality(&v, 1, 30).unwrap();
    thread::sleep(Duration::from_millis(200));
    let slow = rate(1.0);
    println!("frame-rate limit: {fast:.0} looks/s at 60, {slow:.0} at 30");
    assert!(slow < fast * 0.75 && slow < 40.0, "30 fps limit: {fast:.0} looks/s before, {slow:.0} after");
    remote::send_bye(&v);
    host_thread.join().unwrap();
    drop((host, viewer));
}

#[test]
fn input_that_makes_no_sense_is_dropped_or_limited_before_it_is_applied() {
    let got: Arc<Mutex<Vec<InputEvent>>> = Arc::default();
    let sink = got.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(move |ev: &InputEvent| sink.lock().unwrap().push(ev.clone()));
    let (v, events, _canvas, ctl, host_thread) = start_scaled_session(inject, true);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Accepted { .. }).then_some(()));
    for ev in [
        InputEvent::Move { x: 5.0, y: -3.0 },                    // outside the screen: kept on its edge
        InputEvent::Move { x: f32::NAN, y: 0.5 },                // not a number: dropped
        InputEvent::Wheel { dy: 1e9, dx: -1e9 },                 // absurd: limited
        InputEvent::Wheel { dy: f32::INFINITY, dx: 0.0 },        // dropped
        InputEvent::Key { vk: 0, ctrl: false, shift: false, alt: false, win: false },      // no such key
        InputEvent::Key { vk: 0xFFFF, ctrl: false, shift: false, alt: false, win: false }, // no such key
        InputEvent::Key { vk: 0x41, ctrl: false, shift: false, alt: false, win: false },   // a real one ends the test
    ] {
        remote::send_input(&v, &ev).unwrap();
    }
    assert!(wait_until(5, || got.lock().unwrap().len() >= 3), "the valid ones arrive");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        *got.lock().unwrap(),
        vec![
            InputEvent::Move { x: 1.0, y: 0.0 },
            InputEvent::Wheel { dy: 30.0, dx: -30.0 },
            InputEvent::Key { vk: 0x41, ctrl: false, shift: false, alt: false, win: false },
        ]
    );
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
}

#[test]
fn the_host_answers_a_ping_and_the_viewer_measures_the_delay() {
    // Raw: the answer is the ping, as it came.
    let (v, rx, ctl, host_thread) = start_sound_host(None);
    v.send_msg(b'T', br#"{"n":42}"#, &[]).unwrap();
    let (json, data) = next_tagged(&rx, b'O', 5_000).expect("the host answers a ping");
    assert_eq!((json.as_slice(), data.len()), (br#"{"n":42}"#.as_slice(), 0));
    v.send_msg(b'T', b"nonsense", &[]).unwrap(); // not a ping: no answer, and the session goes on
    assert!(next_tagged(&rx, b'O', 500).is_none());
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
    // The viewer pings by itself and keeps the last round trip.
    let (v, events, canvas, ctl, host_thread) = start_scaled_session(Arc::new(|_: &InputEvent| {}), false);
    assert_eq!(canvas.lock().unwrap().rtt, None, "nothing measured yet");
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));
    assert!(wait_until(10, || canvas.lock().unwrap().rtt.is_some()), "the first ping is answered");
    let rtt = canvas.lock().unwrap().rtt.unwrap();
    assert!(rtt < Duration::from_secs(2), "{rtt:?} on the same PC");
    assert!(canvas.lock().unwrap().bytes > 0, "the received pictures are counted");
    remote::send_bye(&v);
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
}

#[test]
fn there_is_no_reconnecting_after_a_stop_only_after_a_dropped_connection() {
    // The waits between tries.
    let waits: Vec<u64> = remote::RECONNECT_WAITS.iter().map(Duration::as_secs).collect();
    assert_eq!(waits, [1, 2, 4, 8, 8]);
    // The shared PC stops the session: the viewer is told it ended (not "lost").
    let (v, events, _canvas, ctl, host_thread) = start_scaled_session(Arc::new(|_: &InputEvent| {}), false);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Frame { .. }).then_some(()));
    ctl.stop.store(true, Ordering::Relaxed);
    let why = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Ended(r) => Some(r),
        ViewerEvent::Lost(r) => panic!("a stop is not a lost connection: {r}"),
        _ => None,
    });
    assert!(why.contains("stopped"), "{why}");
    host_thread.join().unwrap();
    assert!(!events.iter().take(50).any(|ev| matches!(ev, ViewerEvent::Lost(_))), "nothing says 'lost' after the stop");
    drop(v);
    // The viewer stops: the host sees the viewer leave.
    let (v, _events, _canvas, _ctl, host_thread) = start_scaled_session(Arc::new(|_: &InputEvent| {}), false);
    thread::sleep(Duration::from_millis(300));
    remote::send_bye(&v);
    assert!(host_thread.join().unwrap().contains("ended the session"));
    // The connection is cut with no goodbye: that is what the viewer tries again after.
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, _) = connect(&viewer, &host, RemoteRequest { v: remote::STREAM_VERSION, ..Default::default() });
    remote::accept(&h, false, &HostControl::new(false)).unwrap();
    let (events, _) = start_viewer(v);
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Accepted { .. }).then_some(()));
    h.close();
    let why = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Lost(r) => Some(r),
        ViewerEvent::Ended(r) => panic!("a cut connection is not an end on purpose: {r}"),
        _ => None,
    });
    assert!(why.contains("lost"), "{why}");
    drop((host, viewer));
}

#[test]
fn pure_digital_silence_is_not_sent() {
    // A source that plays nothing at first (all zeros), then a sound: only the sound is sent.
    let loud = Arc::new(AtomicBool::new(false));
    let l = loud.clone();
    let source: audio::Source = Arc::new(move |mut on_packet, _pid| {
        let (alive, l) = (Arc::new(AtomicBool::new(true)), l.clone());
        let a = alive.clone();
        thread::spawn(move || {
            while a.load(Ordering::Relaxed) {
                on_packet(if l.load(Ordering::Relaxed) { ramp() } else { vec![0; audio::PACKET_SAMPLES] });
                thread::sleep(Duration::from_millis(20));
            }
        });
        Ok(Box::new(StopCapture(alive)) as Box<dyn Send>)
    });
    let (v, rx, ctl, host_thread) = start_sound_host(Some(source));
    remote::send_listen(&v, true).unwrap();
    assert!(next_tagged(&rx, b'M', 1_500).is_none(), "silence is not worth sending");
    loud.store(true, Ordering::Relaxed);
    let (_, data) = next_tagged(&rx, b'M', 5_000).expect("the sound arrives");
    assert_eq!(audio::decode_packet(&data), Some(ramp()));
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
}

// ------------------------------------------------------------ Single app

/// A fake set of windows on the shared PC: the host's doings (raising, resizing) are recorded here.
struct FakeWindows {
    list: Mutex<Vec<WinInfo>>,
    foreground: AtomicU32,
    raised: Mutex<Vec<u64>>,
    resized: Mutex<Vec<(u64, u32, u32)>>,
}

impl FakeWindows {
    fn new(list: Vec<WinInfo>) -> Arc<FakeWindows> {
        Arc::new(FakeWindows { list: Mutex::new(list), foreground: AtomicU32::new(0), raised: Mutex::default(), resized: Mutex::default() })
    }
    fn raised(&self) -> Vec<u64> {
        self.raised.lock().unwrap().clone()
    }
    fn resized(&self) -> Vec<(u64, u32, u32)> {
        self.resized.lock().unwrap().clone()
    }
    fn close(&self, hwnd: u64) {
        self.list.lock().unwrap().retain(|w| w.hwnd != hwnd);
    }
}

impl WindowSystem for FakeWindows {
    fn windows(&self, details: bool) -> Vec<WinInfo> {
        let mut all = self.list.lock().unwrap().clone();
        if !details {
            all.iter_mut().for_each(|w| (w.title, w.class, w.exe) = Default::default());
        }
        all
    }
    fn icon(&self, hwnd: u64) -> Option<Vec<u8>> {
        (hwnd == 100).then(|| vec![1, 2, 3, 4])
    }
    fn raise(&self, hwnd: u64) {
        self.raised.lock().unwrap().push(hwnd);
        let pid = self.list.lock().unwrap().iter().find(|w| w.hwnd == hwnd).map_or(0, |w| w.pid);
        self.foreground.store(pid, Ordering::Relaxed);
    }
    fn foreground_pid(&self) -> u32 {
        self.foreground.load(Ordering::Relaxed)
    }
    fn resize(&self, hwnd: u64, w: u32, h: u32) {
        self.resized.lock().unwrap().push((hwnd, w, h));
    }
}

fn window(hwnd: u64, pid: u32, title: &str, rect: Area) -> WinInfo {
    WinInfo { hwnd, pid, title: title.into(), exe: format!("prog{pid}.exe"), rect, shown: true, ..Default::default() }
}

/// Notepad (100) with a menu hanging out of its bottom edge (101) and a second Notepad window of its own right
/// beside it (102: not part of the first one's zone), a calculator (200), this program's own window, and one that
/// Windows hides.
fn fake_desktop() -> Arc<FakeWindows> {
    let mut menu = window(101, 20, "", (250, 400, 100, 60));
    menu.owner = 100;
    menu.popup = true;
    let mut hidden = window(400, 40, "Hidden", (0, 0, 100, 100));
    hidden.shown = false;
    FakeWindows::new(vec![
        menu,
        window(100, 20, "Notepad", (200, 100, 400, 300)),
        window(102, 20, "Notepad (second window)", (604, 100, 200, 300)),
        window(200, 30, "Calculator", (900, 50, 300, 400)),
        window(300, std::process::id(), "LAN Command Chat", (0, 0, 800, 600)),
        hidden,
    ])
}

/// A fake screen that notes which part of the desktop it was asked for and gives a picture of that size.
fn recording_screen(areas: Arc<Mutex<Vec<Option<Area>>>>) -> impl FnMut(Option<Area>, u32, &mut Vec<u8>) -> Option<(u32, u32, Option<bool>)> {
    move |area, _max_w, out| {
        areas.lock().unwrap().push(area);
        let (w, h) = area.map_or((320, 200), |a| (a.2 as u32, a.3 as u32));
        *out = solid(w, h, [200, 40, 10, 255]);
        Some((w, h, None))
    }
}

const DESKTOP: Area = (0, 0, 1920, 1080);

#[test]
fn one_app_is_listed_after_the_permission_chosen_from_the_list_and_driven_by_zone_positions() {
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, req) = connect(&viewer, &host, RemoteRequest { control: true, v: remote::STREAM_VERSION, app: true, ..Default::default() });
    assert!(req.app, "the host reads that the viewer wants one app");
    let (events, canvas) = start_viewer_with(v.clone(), Canvas { app: true, ..Default::default() });
    assert!(events.recv_timeout(Duration::from_millis(500)).is_err(), "nothing, not even the list, before the host lets the viewer in");

    let win = fake_desktop();
    let (areas, got): (Arc<Mutex<Vec<Option<Area>>>>, Arc<Mutex<Vec<InputEvent>>>) = Default::default();
    let heard: Arc<Mutex<Vec<Option<u32>>>> = Arc::default();
    let sound = heard.clone();
    let mut ctl = HostControl::with_monitors(true, DESKTOP, vec![remote::Monitor { x: 0, y: 0, w: 1920, h: 1080, primary: true }]);
    ctl.apps = Some(win.clone());
    ctl.single_app = true;
    ctl.audio = Some(Arc::new(move |_, pid| {
        sound.lock().unwrap().push(pid);
        Ok(Box::new(()) as Box<dyn Send>)
    }));
    remote::accept(&h, true, &ctl).unwrap();
    let (host_ctl, sink, seen) = (ctl.clone(), got.clone(), areas.clone());
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(move |ev: &InputEvent| sink.lock().unwrap().push(ev.clone()));
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, recording_screen(seen), inject));

    // The viewer is told the host knows "Single app", and nothing about the PC's monitors; then the list comes.
    let (apps, monitors) = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Accepted { apps, monitors, .. } => Some((apps, monitors)),
        _ => None,
    });
    assert!(apps && monitors.is_empty());
    let list = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Apps(list) => Some(list),
        _ => None,
    });
    let seen_list: Vec<(u64, &str)> = list.iter().map(|(i, _)| (i.hwnd, i.title.as_str())).collect();
    assert_eq!(
        seen_list,
        vec![(100, "Notepad"), (102, "Notepad (second window)"), (200, "Calculator")],
        "no menu, no hidden window, not this program"
    );
    assert_eq!((list[0].1.clone(), list[1].1.clone()), (Some(vec![1, 2, 3, 4]), None), "the icon of the first");
    assert_eq!((list[0].0.exe.as_str(), list[0].0.w, list[0].0.h), ("prog20.exe", 400, 300));

    // While the viewer is choosing, no picture is taken and no input is applied.
    thread::sleep(Duration::from_millis(400));
    remote::send_input(&v, &InputEvent::Move { x: 0.5, y: 0.5 }).unwrap();
    // A window that was not in the list (this program's, a hidden one, a made-up one) is ignored.
    for hwnd in [300, 400, 101, 12_345] {
        remote::send_app_pick(&v, hwnd).unwrap();
    }
    thread::sleep(Duration::from_millis(500));
    assert!(areas.lock().unwrap().is_empty() && win.raised().is_empty() && got.lock().unwrap().is_empty());

    // Notepad: raised, and only its zone (the window and its menu, not the second Notepad window 4 pixels beside it) is taken and sent.
    remote::send_app_pick(&v, 100).unwrap();
    let zone: Area = (200, 100, 400, 360);
    assert!(wait_until(10, || canvas.lock().unwrap().width == 400), "the picture is the zone");
    assert_eq!(canvas.lock().unwrap().height, 360);
    assert_eq!(win.raised(), vec![100]);
    assert!(areas.lock().unwrap().iter().all(|a| *a == Some(zone)), "nothing outside the zone is ever taken");
    // The sound is asked for with the program's process id.
    remote::send_listen(&v, true).unwrap();
    assert!(wait_until(5, || heard.lock().unwrap().last() == Some(&Some(20))));

    // Positions are positions in the zone's picture; ones outside it are brought to its edge.
    remote::send_input(&v, &InputEvent::Move { x: 0.5, y: 0.5 }).unwrap();
    remote::send_input(&v, &InputEvent::Move { x: 5.0, y: -3.0 }).unwrap();
    assert!(wait_until(5, || got.lock().unwrap().len() == 2));
    let (cx, cy) = remote::to_desktop(0.5, 0.5, Some(zone), DESKTOP);
    assert!((cx - 400.0 / 1920.0).abs() < 1e-6 && (cy - 280.0 / 1080.0).abs() < 1e-6);
    let (ex, ey) = remote::to_desktop(1.0, 0.0, Some(zone), DESKTOP);
    assert_eq!(*got.lock().unwrap(), vec![InputEvent::Move { x: cx, y: cy }, InputEvent::Move { x: ex, y: ey }]);
    assert!((ex - 600.0 / 1920.0).abs() < 1e-6 && (ey - 100.0 / 1080.0).abs() < 1e-6, "the zone's top-right corner");

    // A click or a key brings the program to the front first, unless it (or one of its menus) already is.
    let left = |down| InputEvent::Button { button: MouseButton::Left, down, ctrl: false, shift: false };
    win.foreground.store(999, Ordering::Relaxed);
    remote::send_input(&v, &left(true)).unwrap();
    assert!(wait_until(5, || got.lock().unwrap().len() == 3));
    assert_eq!(win.raised(), vec![100, 100]);
    remote::send_input(&v, &left(false)).unwrap();
    remote::send_input(&v, &InputEvent::Key { vk: 0x41, ctrl: false, shift: false, alt: false, win: false }).unwrap();
    assert!(wait_until(5, || got.lock().unwrap().len() == 5));
    assert_eq!(win.raised(), vec![100, 100], "it is in front now");
    win.foreground.store(999, Ordering::Relaxed);
    remote::send_input(&v, &InputEvent::Text { text: "x".into() }).unwrap();
    assert!(wait_until(5, || got.lock().unwrap().len() == 6));
    assert_eq!(win.raised(), vec![100, 100, 100]);

    // A resize is applied once the viewer stops asking, and only the last size counts.
    remote::send_app_size(&v, 650, 480).unwrap();
    remote::send_app_size(&v, 700, 500).unwrap();
    assert!(wait_until(5, || !win.resized().is_empty()));
    thread::sleep(Duration::from_millis(500));
    assert_eq!(win.resized(), vec![(100, 700, 500)]);

    // Back to the list: pictures stop, and the list comes again (also when it is asked for).
    remote::send_app_pick(&v, 0).unwrap();
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Apps(_)).then_some(()));
    thread::sleep(Duration::from_millis(300));
    let taken = areas.lock().unwrap().len();
    remote::send_app_list_request(&v).unwrap();
    next_matching(&events, 10, |ev| matches!(ev, ViewerEvent::Apps(_)).then_some(()));
    thread::sleep(Duration::from_millis(400));
    assert_eq!(areas.lock().unwrap().len(), taken, "nothing is taken while the viewer chooses");
    let before = got.lock().unwrap().len();
    remote::send_input(&v, &InputEvent::Move { x: 0.1, y: 0.1 }).unwrap();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(got.lock().unwrap().len(), before, "no input while no window is shared");

    // The calculator is chosen and then closed on the host: the session ends and says why.
    remote::send_app_pick(&v, 200).unwrap();
    assert!(wait_until(10, || canvas.lock().unwrap().width == 300 && canvas.lock().unwrap().height == 400));
    win.close(200);
    let why = next_matching(&events, 15, |ev| match ev {
        ViewerEvent::Ended(r) => Some(r),
        _ => None,
    });
    assert_eq!(why, remote::APP_CLOSED);
    assert_eq!(host_thread.join().unwrap(), remote::APP_CLOSED);
}

#[test]
fn a_viewer_asking_for_one_app_leaves_a_host_that_cannot_share_one() {
    let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
    let (v, h, req) = connect(&viewer, &host, RemoteRequest { control: true, v: remote::STREAM_VERSION, app: true, ..Default::default() });
    assert!(req.app);
    // An older host reads the request without knowing `app`, and its `A` has no `apps`: it would share the whole screen.
    let ctl = HostControl::new(true);
    remote::accept(&h, true, &ctl).unwrap();
    let host_ctl = ctl.clone();
    let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
    let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
    let (events, canvas) = start_viewer_with(v, Canvas { app: true, ..Default::default() });
    let apps = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Accepted { apps, .. } => Some(apps),
        _ => None,
    });
    assert!(!apps);
    let why = next_matching(&events, 10, |ev| match ev {
        ViewerEvent::Ended(r) => Some(r),
        _ => None,
    });
    assert_eq!(why, remote::APP_NEEDS_UPDATE);
    assert_eq!(canvas.lock().unwrap().frames, 0, "no picture of the screen was taken in");
    ctl.stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap();
}

#[test]
fn the_app_messages_are_only_used_when_both_sides_use_them() {
    // (the host knows "Single app", and the session is about it) for an old host and for a new host in a normal session.
    for supports in [false, true] {
        let (host, viewer) = (start_node("HOST"), start_node("VIEWER"));
        let (v, h, req) = connect(&viewer, &host, RemoteRequest { control: true, v: remote::STREAM_VERSION, ..Default::default() });
        assert!(!req.app);
        let win = fake_desktop();
        let mut ctl = HostControl::new(true);
        if supports {
            ctl.apps = Some(win.clone());
        }
        remote::accept(&h, true, &ctl).unwrap();
        let host_ctl = ctl.clone();
        let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(|_: &InputEvent| {});
        let host_thread = thread::spawn(move || remote::run_host(h, host_ctl, fake_screen(), inject));
        let rx = raw_messages(v.clone());
        let (json, _) = next_tagged(&rx, b'A', 5_000).expect("accepted");
        let a: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(a.get("apps").is_some(), supports, "`apps` is said only by a host that can, and left out otherwise: {a}");
        // Even if a viewer sends the new messages, they do nothing here and no list ever comes.
        remote::send_app_list_request(&v).unwrap();
        remote::send_app_pick(&v, 100).unwrap();
        remote::send_app_size(&v, 500, 500).unwrap();
        assert!(next_tagged(&rx, b'a', 1_200).is_none(), "no list unless the session is about one app");
        assert!(win.raised().is_empty() && win.resized().is_empty());
        ctl.stop.store(true, Ordering::Relaxed);
        host_thread.join().unwrap();
        std::mem::forget((host, viewer));
    }
}
