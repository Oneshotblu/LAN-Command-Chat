//! Remote screen sharing between two nodes on 127.0.0.1: the request reaches the shared
//! PC, screen images flow to the viewer, mouse and keyboard flow back (recorded here,
//! never really applied), and either side can end the session.

mod common;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use crossbeam_channel::{Receiver, unbounded};
use lancc::remote::{self, Canvas, Codec, CodecChoice, HostControl, InputEvent, MouseButton, RemoteRequest, ViewerEvent};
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
    let (tx, rx) = unbounded();
    let canvas = Arc::new(Mutex::new(Canvas::default()));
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
        ViewerEvent::Accepted { control, screen_w, screen_h, monitors, screen } => Some((control, screen_w, screen_h, monitors, screen)),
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
    remote::send_quality(&v, 2).unwrap();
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
            Ok(ViewerEvent::Ended(why)) => panic!("the session ended: {why}"),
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
