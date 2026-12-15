//! Remote screen sharing in the window: asking to see another computer, the request
//! prompt on the shared PC, the live view with mouse and keyboard, the red "your screen
//! is shared" bars, and Settings › Remote control.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Color32, CornerRadius, Event, Key, Layout, PointerButton, RichText, vec2};
use lancc::remote::{self, Canvas, Codec, CodecChoice, HostControl, InputEvent, MouseButton, RemoteRequest, ViewerEvent};
use lancc::transport::{RemoteChannel, SendTarget};

/// How long the person at the shared PC has to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// Wrong master passwords allowed before a pause.
const MAX_TRIES: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(5 * 60);
pub(super) const MIN_PASSWORD: usize = 6;
const RED: Color32 = Color32::from_rgb(0xc8, 0x1e, 0x1e);

/// News from the session threads.
pub(super) enum RemoteMsg {
    Opened { id: u64, channel: RemoteChannel },
    OpenFailed { id: u64, error: String },
    Viewer { id: u64, ev: ViewerEvent },
    HostEnded { id: u64, reason: String },
}

enum Outgoing {
    Input(InputEvent),
    /// Quality level (0-2 or Data saver) and the frame-rate limit.
    Quality(u8, u32),
    Screen(i32),
    Codec(CodecChoice),
    /// Sound from the other PC on or off.
    Audio(bool),
    /// "Single app": the list of windows again; share this window (0 = back to the list); make it this big.
    AppList,
    AppPick(u64),
    AppSize(u32, u32),
    Bye,
}

/// "See and control screen" dialog.
pub(super) struct AskRemote {
    peer_id: String,
    control: bool,
    /// "Single app": one program of that PC in a window of its own (always with mouse and keyboard).
    app: bool,
    use_password: bool,
    password: String,
    /// 6-digit code from the other PC's authenticator app (two-step verification).
    code: String,
}

/// Mouse moves are the only events that can be merged (the newest position is all that counts).
fn is_move(o: &Outgoing) -> bool {
    matches!(o, Outgoing::Input(InputEvent::Move { .. }))
}

/// Getting a dropped session back: the number of the try (1 to 5), when it starts, and whether it has started.
struct Retry {
    n: usize,
    at: Instant,
    started: bool,
}

#[derive(Clone, PartialEq)]
enum Phase {
    Connecting,
    Waiting,
    Live,
    Ended(String),
}

/// One window of the other PC in the "Single app" list: what it says, and its icon (picture and window icon).
#[derive(Clone)]
struct AppEntry {
    item: remote::AppItem,
    tex: Option<TextureHandle>,
    icon: Option<Arc<egui::IconData>>,
}

/// "Single app" in a viewing session: the list to choose from, and the app being shown.
#[derive(Default)]
struct AppView {
    list: Vec<AppEntry>,
    /// The list has arrived at least once.
    got_list: bool,
    search: String,
    /// The app shown (None = the list is).
    chosen: Option<AppEntry>,
    /// The app to open again when the new list arrives after a dropped connection.
    again: Option<AppEntry>,
    /// A picture of the chosen app has arrived (not one of an app shown before).
    fresh: bool,
    /// The window still has to take the size of the app's first picture.
    size_pending: bool,
    /// While the window changes size by itself: the inner size it should come to, and until when to wait for it.
    settling: Option<(egui::Vec2, Instant)>,
    /// The size (pixels) the other PC's window has, as far as is known, and when it was last asked to change.
    sent: egui::Vec2,
    sent_at: Option<Instant>,
}

/// A window of the list with its PNG icon turned into pictures.
fn app_entry(ctx: &egui::Context, (item, png): (remote::AppItem, Option<Vec<u8>>)) -> AppEntry {
    let img = png
        .and_then(|p| image::load_from_memory_with_format(&p, image::ImageFormat::Png).ok())
        .map(|i| i.into_rgba8())
        .filter(|i| i.width() <= 64 && i.height() <= 64);
    let tex = img.as_ref().map(|i| {
        let size = [i.width() as usize, i.height() as usize];
        ctx.load_texture(format!("app-icon-{}", item.hwnd), egui::ColorImage::from_rgba_unmultiplied(size, i.as_raw()), egui::TextureOptions::LINEAR)
    });
    let icon = img.map(|i| Arc::new(egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() }));
    AppEntry { item, tex, icon }
}

/// After a dropped connection: which window of the new list is the app that was open (the same window, else
/// the same program with the same title).
fn find_again(list: &[AppEntry], prev: &remote::AppItem) -> Option<usize> {
    list.iter()
        .position(|e| e.item.hwnd == prev.hwnd && e.item.pid == prev.pid)
        .or_else(|| list.iter().position(|e| e.item.exe == prev.exe && e.item.title == prev.title))
}

/// This device watching another one.
pub(super) struct ViewSession {
    id: u64,
    peer_id: String,
    name: String,
    phase: Phase,
    with_password: bool,
    want_control: bool,
    /// The other side allows mouse and keyboard.
    control: bool,
    /// My switch: send my mouse and keyboard.
    input_on: bool,
    out: Option<Sender<Outgoing>>,
    channel: Option<RemoteChannel>,
    /// What was asked of the other PC (kept to ask again after a dropped connection).
    request: String,
    /// Reconnecting after the connection dropped (None = connected, or it never was).
    retry: Option<Retry>,
    /// The other screen, kept up to date by the session thread.
    canvas: Arc<Mutex<Canvas>>,
    /// How pictures arrive ("H.264 · … (hardware)", "PyroWave"; empty = JPEG).
    codec: String,
    /// The same as a kind and as the short label of the toolbar chip ("PyroWave", "H.264 · NVENC", "JPEG").
    kind: Codec,
    chip: String,
    /// My choice of codec for this session, and the formats besides JPEG the other PC may send.
    choice: CodecChoice,
    host_codecs: Vec<String>,
    /// My switch: share the clipboard with the other PC while I control it.
    share_clip: bool,
    tex: Option<TextureHandle>,
    frame_size: [usize; 2],
    /// When pictures arrived (last 2 s, for the fps counter).
    frames: VecDeque<Instant>,
    seen_frames: u64,
    /// Phone: pinch zoom (1 = whole screen) and pan offset in points.
    zoom: f32,
    pan: egui::Vec2,
    /// Phone: a finger is down but it isn't yet clear whether it's a tap, a drag or a pinch.
    touch: Option<(Pos2, Instant)>,
    /// Phone: two fingers were used; ignore the fingers until they're all lifted.
    pinching: bool,
    /// Phone: a finger on the touchpad (the free space around the picture).
    pad: Option<Pad>,
    /// The shared PC's monitors and the one shown (-1 = all).
    monitors: Vec<remote::Monitor>,
    screen: i32,
    /// Why remote control is stuck over there right now (UAC prompt, admin window…).
    warning: Option<String>,
    quality: u8,
    /// My frame-rate limit (30 or 60; Data saver always sends 30).
    fps_cap: u32,
    /// My switch: the statistics over the picture, and what they show besides the fps and the codec.
    stats: bool,
    mbps: f32,
    rtt: Option<Duration>,
    /// Bytes received at times (the last 2 s), for the Mbit/s.
    bytes: VecDeque<(Instant, u64)>,
    held: u8,
    last_pos: Option<(f32, f32)>,
    typing: Option<String>,
    right_next: bool,
    fullscreen: bool,
    /// PC: tries left to make the picture area match the remote monitor's proportions (the window is resized).
    fit: u8,
    /// PC: the window size before the picture changed it (given back when the session ends).
    saved_size: Option<egui::Vec2>,
    /// The size of the area the picture is drawn in (last frame).
    area: egui::Vec2,
    /// Height of the "Type…" panel when it was last shown.
    type_h: f32,
    /// "Single app": the list of the other PC's apps and the one shown (None = the whole screen).
    app: Option<AppView>,
}

/// The codec chip: how pictures arrive now ("PyroWave", "H.264 · NVENC", "JPEG"), a menu with the
/// choice for this session. Fixed width, so a change of codec never pushes the buttons along; on a
/// phone only when it fits in the row (the toolbar wraps).
fn codec_menu(ui: &mut Ui, s: &mut ViewSession, mobile: bool) {
    let width = if mobile { 124.0 } else { 148.0 };
    if mobile && ui.available_width() < width {
        return;
    }
    let shown = if s.chip.is_empty() { "JPEG".to_string() } else { s.chip.clone() };
    // Only formats both PCs can do. An older host doesn't know the menu: nothing to choose there.
    let mine = RemoteRequest::my_codecs();
    let can = |name: &str| s.host_codecs.iter().any(|c| c == name) && mine.iter().any(|c| c == name);
    let (pyro, h264, jpeg) = (can("pyrowave"), can("h264"), !s.host_codecs.is_empty());
    let hover = match s.kind {
        Codec::PyroWave => "PyroWave: GPU wavelet video, very fast and sharp, made for wired networks".to_string(),
        Codec::H264 => s.codec.clone(),
        Codec::Jpeg => "JPEG pictures of the parts of the screen that changed".to_string(),
    };
    let before = s.choice;
    let res = egui::ComboBox::from_id_salt("remote-codec").width(width).selected_text(RichText::new(shown).size(12.0)).show_ui(ui, |ui| {
        ui.selectable_value(&mut s.choice, CodecChoice::Auto, "Auto").on_hover_text("The shared PC chooses: PyroWave when both PCs can, else H.264, else JPEG");
        if pyro {
            ui.selectable_value(&mut s.choice, CodecChoice::PyroWave, "PyroWave").on_hover_text("GPU wavelet video: very fast and sharp, needs a fast wired network");
        }
        if h264 {
            ui.selectable_value(&mut s.choice, CodecChoice::H264, "H.264").on_hover_text("Video from the graphics card: light on the network");
        }
        if jpeg {
            ui.selectable_value(&mut s.choice, CodecChoice::Jpeg, "JPEG").on_hover_text("Plain pictures: works everywhere");
        }
    });
    res.response.on_hover_text(hover);
    if s.choice != before
        && let Some(o) = &s.out
    {
        let _ = o.send(Outgoing::Codec(s.choice));
    }
}

/// The smallest window the app normally has (see main.rs); the session lowers it so a very wide or
/// tall remote monitor can fill the window without black bars.
const NORMAL_MIN_SIZE: egui::Vec2 = vec2(860.0, 560.0);
const SESSION_MIN_SIZE: egui::Vec2 = vec2(360.0, 160.0);
/// Tries to settle the window on the right size (the system applies a resize a frame or two later).
const FIT_TRIES: u8 = 6;

impl ViewSession {
    /// The session is over for good: give the window back, leave full screen, show why.
    fn end(&mut self, ctx: &egui::Context, reason: String) {
        self.restore_window(ctx);
        if self.fullscreen {
            self.fullscreen = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        self.phase = Phase::Ended(reason);
        self.out = None;
        self.channel = None;
        self.retry = None;
    }

    /// The connection dropped, or a try to get it back failed: wait for the next try, or give up after the last.
    fn retry_next(&mut self, ctx: &egui::Context, why: &str) {
        self.out = None;
        self.channel = None;
        let done = self.retry.as_ref().map_or(0, |r| r.n);
        match remote::RECONNECT_WAITS.get(done) {
            Some(wait) => self.retry = Some(Retry { n: done + 1, at: Instant::now() + *wait, started: false }),
            None => self.end(ctx, format!("{why} It couldn't be restored after {done} tries.")),
        }
    }

    /// Give the window back the size it had before the picture changed it.
    fn restore_window(&mut self, ctx: &egui::Context) {
        self.fit = 0;
        if let Some(size) = self.saved_size.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(NORMAL_MIN_SIZE));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
    }

    /// Resize the window so the picture area has the remote monitor's proportions (no black bars):
    /// same width, height from the proportions plus the toolbar (and whatever else is around the
    /// picture); scaled down when it wouldn't fit the screen's work area. Runs after a change
    /// (`fit` > 0): the first picture, another monitor, the Type… box.
    fn fit_window(&mut self, ctx: &egui::Context) {
        if self.fit == 0 {
            return;
        }
        let vp = ctx.input(|i| i.viewport().clone());
        if self.fullscreen || vp.maximized == Some(true) || vp.minimized == Some(true) || self.frame_size[1] == 0 {
            self.fit = 0;
            return;
        }
        let aspect = self.frame_size[0] as f32 / self.frame_size[1] as f32;
        let win = ctx.content_rect().size();
        if (self.area.x / aspect - self.area.y).abs() < 1.5 {
            self.fit = 0; // right already
            return;
        }
        self.fit -= 1;
        ctx.request_repaint();
        let chrome = win.y - self.area.y; // toolbar, host bar, Type… panel
        let ppp = ctx.pixels_per_point();
        let outer = vp.outer_rect.unwrap_or(Rect::from_min_size(Pos2::ZERO, win));
        let deco = vp.outer_rect.zip(vp.inner_rect).map(|(o, i)| o.size() - i.size()).unwrap_or(vec2(16.0, 39.0));
        // The work area of the screen the window is on, in points.
        let work = platform::work_area_at((outer.center().x * ppp) as i32, (outer.center().y * ppp) as i32)
            .map(|(x, y, w, h)| Rect::from_min_size(Pos2::new(x as f32, y as f32) / ppp, vec2(w as f32, h as f32) / ppp));
        let (max_w, max_h) = match work {
            Some(w) => (w.width() - deco.x, w.height() - deco.y),
            None => (f32::MAX, f32::MAX),
        };
        let pw = win.x.min(max_w).min((max_h - chrome) * aspect).max(SESSION_MIN_SIZE.x);
        let target = vec2(pw.round(), (chrome + pw / aspect).round());
        if (target - win).abs().max_elem() < 1.0 {
            return;
        }
        if self.saved_size.is_none() {
            self.saved_size = Some(win);
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(SESSION_MIN_SIZE));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
        // Growing downwards must not push the window off the bottom of the screen.
        if let Some(w) = work {
            let bottom = outer.min.y + target.y + deco.y;
            if bottom > w.max.y {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(outer.min.x, (w.max.y - target.y - deco.y).max(w.min.y))));
            }
        }
    }

    /// "Single app": show this window of the list (None = back to the list).
    fn pick_app(&mut self, entry: Option<AppEntry>) {
        let hwnd = entry.as_ref().map_or(0, |e| e.item.hwnd);
        if let Some(a) = &mut self.app {
            (a.fresh, a.size_pending, a.settling, a.chosen) = (false, entry.is_some(), None, entry);
        }
        (self.zoom, self.pan) = (1.0, egui::Vec2::ZERO);
        if let Some(o) = &self.out {
            let _ = o.send(Outgoing::AppPick(hwnd));
        }
    }

    fn send(&self, ev: InputEvent) {
        if let Some(o) = &self.out {
            let _ = o.send(Outgoing::Input(ev));
        }
    }
    fn key(&self, vk: u16, ctrl: bool, shift: bool, alt: bool, win: bool) {
        self.send(InputEvent::Key { vk, ctrl, shift, alt, win });
    }
}

/// A finger on the touchpad area: moves the pointer like a laptop touchpad.
#[derive(Clone, Copy)]
struct Pad {
    start: Pos2,
    last: Pos2,
    at: Instant,
    /// It has moved (so lifting it isn't a tap).
    moved: bool,
    /// Held still for a moment: the button is down and moving drags.
    holding: bool,
}

/// Someone asked to see this PC; waiting for the answer here.
pub(super) struct PendingAsk {
    peer_id: String,
    name: String,
    ip: String,
    verified: bool,
    control: bool,
    /// The other PC can show H.264 video, and PyroWave.
    h264: bool,
    pyro: bool,
    /// The other PC can share its clipboard.
    clip: bool,
    /// It wants one app of this PC ("Single app"), not the screen.
    app: bool,
    channel: Option<RemoteChannel>,
    at: Instant,
}

/// This PC's screen is being shared.
pub(super) struct HostSession {
    id: u64,
    /// The device watching (a new request from it replaces a stuck session).
    peer_id: String,
    name: String,
    ctl: HostControl,
    started: Instant,
}

pub(super) struct RemoteState {
    pub(super) ask: Option<AskRemote>,
    pub(super) view: Option<ViewSession>,
    pub(super) pending: Option<PendingAsk>,
    pub(super) host: Option<HostSession>,
    /// The floating "your screen is shared" bar (native window) while sharing.
    host_bar: Option<lancc::hostbar::HostBar>,
    /// Wrong master passwords per device: (count, paused until).
    tries: HashMap<String, (u32, Option<Instant>)>,
    /// Last authenticator time step accepted (a code can't be used twice).
    totp_last: Option<u64>,
    next_id: u64,
    tx: Sender<RemoteMsg>,
    rx: Receiver<RemoteMsg>,
}

impl Default for RemoteState {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        RemoteState { ask: None, view: None, pending: None, host: None, host_bar: None, tries: HashMap::new(), totp_last: None, next_id: 0, tx, rx }
    }
}

impl RemoteState {
    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// The app is closing: end every session.
    pub(super) fn shutdown(&mut self) {
        if let Some(v) = &self.view {
            if let Some(o) = &v.out {
                let _ = o.send(Outgoing::Bye);
            }
            if let Some(c) = &v.channel {
                c.close();
            }
        }
        if let Some(h) = &self.host {
            h.ctl.stop.store(true, Ordering::Relaxed);
        }
        if let Some(c) = self.pending.as_ref().and_then(|p| p.channel.as_ref()) {
            c.close();
        }
    }
}

fn refuse(channel: Option<RemoteChannel>, why: &str) {
    if let Some(ch) = channel {
        let why = why.to_string();
        std::thread::spawn(move || remote::deny(&ch, &why));
    }
}

/// The window of "Single app" (the chat's window is the root one).
fn app_window_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("single-app-window")
}

impl App {
    /// The remote view takes over the chat's window: everything but "Single app" on a PC, which has a window of its own.
    pub(super) fn remote_fills_window(&self) -> bool {
        self.remote.view.as_ref().is_some_and(|s| s.app.is_none() || self.mobile)
    }

    /// "Single app" on a PC: the other PC's app in a window of its own (the chat's window stays usable).
    /// Closing that window ends the session.
    pub(super) fn draw_app_window(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(s) = self.remote.view.as_ref().filter(|s| s.app.is_some() && !self.mobile) else { return };
        let chosen = s.app.as_ref().and_then(|a| a.chosen.as_ref());
        let title = format!("{} — {}", chosen.map_or("Choose an app", |c| c.item.title.as_str()), s.name);
        let mut builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([560.0, 480.0]).with_min_inner_size([320.0, 200.0]);
        if let Some(icon) = chosen.and_then(|c| c.icon.clone()) {
            builder = builder.with_icon(icon);
        }
        let pal = *pal;
        let mut closed = false;
        ctx.show_viewport_immediate(app_window_id(), builder, |ui, _class| {
            if ui.input(|i| i.viewport().close_requested()) {
                // Alt+F4 typed while controlling the app is meant for that app (it was sent there).
                let controlling = self.remote.view.as_ref().is_some_and(|s| s.phase == Phase::Live && s.control && s.input_on);
                if controlling && ui.input(|i| i.modifiers.alt) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
                } else {
                    closed = true;
                }
                return;
            }
            self.draw_remote_view(ui, &pal);
        });
        if closed {
            self.stop_view(ctx);
        }
    }

    // ------------------------------------------------------------- viewer side

    /// "See and control screen" on a computer.
    pub(super) fn ask_remote(&mut self, peer_id: String) {
        if super::homebot::is_bot(&peer_id) || self.peer(&peer_id).is_none() {
            return;
        }
        if self.remote.view.is_some() {
            self.toast("You're already looking at another screen. Stop that session first.", ToastKind::Info);
            return;
        }
        self.remote.ask = Some(AskRemote { peer_id, control: true, app: false, use_password: false, password: String::new(), code: String::new() });
    }

    fn start_view(&mut self, peer_id: String, control: bool, password: Option<String>, code: Option<String>, app: bool) {
        let Some(peer) = self.peer(&peer_id) else { return };
        let name = peer.name().to_string();
        let id = self.remote.next();
        // The sound starts on when this session controls the PC (and it was left on); the clipboard is offered too.
        let canvas = Arc::new(Mutex::new(Canvas {
            audio_on: self.settings.remote_audio && control,
            clipboard: Some(remote::system_clipboard()),
            app,
            ..Default::default()
        }));
        let mut s = ViewSession {
            id,
            peer_id: peer_id.clone(),
            name: name.clone(),
            phase: Phase::Connecting,
            with_password: password.is_some(),
            want_control: control,
            control: false,
            input_on: false,
            out: None,
            channel: None,
            request: String::new(),
            retry: None,
            canvas: canvas.clone(),
            codec: String::new(),
            kind: Codec::Jpeg,
            chip: String::new(),
            choice: CodecChoice::Auto,
            host_codecs: Vec::new(),
            share_clip: true,
            tex: None,
            frame_size: [1, 1],
            frames: VecDeque::new(),
            seen_frames: 0,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            touch: None,
            pinching: false,
            pad: None,
            monitors: Vec::new(),
            screen: -1,
            warning: None,
            quality: 1,
            fps_cap: 60,
            stats: false,
            mbps: 0.0,
            rtt: None,
            bytes: VecDeque::new(),
            held: 0,
            last_pos: None,
            typing: None,
            right_next: false,
            fullscreen: false,
            fit: 0,
            saved_size: None,
            area: egui::Vec2::ZERO,
            type_h: 0.0,
            app: app.then(AppView::default),
        };
        if self.opts.demo {
            // Demo: a sample desktop, already connected.
            let shot = lancc::imaging::sample_screenshot(1600, 900, 3);
            {
                let mut c = canvas.lock().unwrap();
                c.width = shot.width();
                c.height = shot.height();
                c.rgba = shot.into_raw();
                c.resized = true;
                c.frames = 1;
                (c.kind, c.chip, c.codec) = (Codec::PyroWave, "PyroWave".into(), "PyroWave (GPU wavelet video)".into());
                c.host_codecs = vec!["pyrowave".into(), "h264".into()];
                (c.host_audio, c.host_clip) = (true, true);
            }
            s.phase = Phase::Live;
            s.control = control;
            s.input_on = control;
            s.monitors = vec![
                remote::Monitor { x: 0, y: 0, w: 2560, h: 1440, primary: true },
                remote::Monitor { x: 2560, y: 0, w: 1920, h: 1080, primary: false },
            ];
            s.screen = 0;
            s.frames.extend([Instant::now(); 16]);
            (s.mbps, s.rtt) = (12.4, Some(Duration::from_millis(7)));
            self.remote.view = Some(s);
            return;
        }
        s.request = RemoteRequest { control, password, code, v: remote::STREAM_VERSION, codecs: RemoteRequest::my_codecs(), clip: true, app }.encode();
        self.remote.view = Some(s);
        self.open_view();
    }

    /// Open the connection for the session in `self.remote.view`: the first time, or again after it dropped
    /// (the news comes back as `RemoteMsg`s carrying the session's current `id`).
    fn open_view(&mut self) {
        let Some(s) = self.remote.view.as_ref() else { return };
        let (id, peer_id, who, request, canvas) = (s.id, s.peer_id.clone(), s.name.clone(), s.request.clone(), s.canvas.clone());
        let addr = self.peer(&peer_id).and_then(|p| p.addr());
        let (tx, ctx) = (self.remote.tx.clone(), self.egui_ctx.clone());
        // An app in a window of its own has to go on while the chat's window is minimized or in the tray.
        let (app_window, chat_shown) = (s.app.is_some() && !self.mobile, self.usage_active.clone());
        let (Some(net), Some(addr)) = (&self.net, addr) else {
            let _ = tx.send(RemoteMsg::OpenFailed { id, error: format!("{who} can't be reached: its address isn't known yet.") });
            ctx.request_repaint();
            return;
        };
        net.node.open_remote_with(SendTarget { device_id: peer_id, addr }, request, move |res| match res {
            Err(f) => {
                let _ = tx.send(RemoteMsg::OpenFailed { id, error: f.friendly(&who) });
                ctx.request_repaint();
            }
            Ok(ch) => {
                let _ = tx.send(RemoteMsg::Opened { id, channel: ch.clone() });
                ctx.request_repaint();
                remote::run_viewer(ch, canvas, |ev| {
                    if !matches!(ev, ViewerEvent::Frame { .. }) {
                        let _ = tx.send(RemoteMsg::Viewer { id, ev });
                    }
                    ctx.request_repaint();
                    // This asks for the chat's window, and eframe only runs that one every 100 ms while it is
                    // minimized or hidden (eframe 0.37 `native/run.rs`, `RequestRepaint`): the app's window asks for itself.
                    if app_window && !chat_shown.load(Ordering::Relaxed) {
                        ctx.request_repaint_of(app_window_id());
                    }
                });
            }
        });
    }

    /// A file dropped on the remote screen: sent to that PC's chat like any other file message.
    fn send_file_to_peer(&mut self, peer_id: &str, pc: &str, path: PathBuf) {
        let size = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => return self.toast("That's a folder. Zip it first, then send the zip file.", ToastKind::Info),
            Err(e) => return self.toast(format!("Couldn't open the file: {e}"), ToastKind::Warn),
        };
        if size > lancc::protocol::MAX_FILE {
            return self.toast("That file is larger than 4 GB and can't be sent.", ToastKind::Warn);
        }
        let name = lancc::protocol::sanitize_file_name(&path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (stored, size) = match self.store.copy_file_in(&id, &name, &path) {
            Ok(r) => r,
            Err(e) => return self.toast(format!("Couldn't read the file: {e}"), ToastKind::Warn),
        };
        let now = lancc::now_ms();
        let rec = MessageRecord {
            id,
            peer_id: peer_id.to_string(),
            outgoing: true,
            kind: lancc::protocol::MsgKind::File,
            text: String::new(),
            image_file: None,
            image_w: 0,
            image_h: 0,
            image_bytes: size,
            status: lancc::store::Status::Sending,
            error: String::new(),
            ts: now,
            reply_to: None,
            reply_snippet: None,
            group_id: None,
            file_name: Some(name.clone()),
            edited_at: 0,
        };
        let _ = self.store.insert_message(&rec);
        self.ensure_conv(peer_id);
        if let Some(c) = self.convs.get_mut(peer_id) {
            c.push(UiMsg::new(rec.clone()));
        }
        if let Some(p) = self.peer_mut(peer_id) {
            p.rec.last_activity = now;
        }
        self.save_peer(peer_id);
        self.dispatch(&rec, lancc::transport::Body::File(stored));
        self.toast(format!("Sending {name} to {pc}…"), ToastKind::Info);
    }

    /// End every remote session (shared screen and viewed screen) and the administrator helper.
    pub(super) fn end_all_remote(&mut self, ctx: &egui::Context) {
        if let Some(h) = self.remote.host.take() {
            h.ctl.stop.store(true, Ordering::Relaxed);
        }
        self.remote.host_bar = None;
        self.stop_view(ctx);
        lancc::admin_input::stop();
    }

    pub(super) fn stop_view(&mut self, ctx: &egui::Context) {
        if let Some(mut s) = self.remote.view.take() {
            s.restore_window(ctx);
            if let Some(o) = &s.out {
                let _ = o.send(Outgoing::Bye);
            } else if let Some(c) = &s.channel {
                c.close();
            }
            if s.fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            if s.phase == Phase::Live {
                self.toast(format!("Remote session with {} ended", s.name), ToastKind::Info);
            }
        }
    }

    /// The window was closed (✕ or Alt+F4) while another PC's screen was shown: end that session
    /// and go back to the chat; the program stays open.
    pub(super) fn end_view_on_close(&mut self, ctx: &egui::Context) {
        // Alt+F4 typed while controlling the other PC is meant for that PC (it was sent there).
        let controlling = self.remote.view.as_ref().is_some_and(|s| s.phase == Phase::Live && s.control && s.input_on);
        if controlling && ctx.input(|i| i.modifiers.alt) {
            return;
        }
        self.stop_view(ctx);
        self.toast("LAN Command Chat stays open. To quit it, close the window again.", ToastKind::Info);
    }

    /// News from the session threads, the newest screen image, unanswered requests.
    pub(super) fn pump_remote(&mut self, ctx: &egui::Context) {
        let msgs: Vec<RemoteMsg> = self.remote.rx.try_iter().collect();
        for m in msgs {
            match m {
                RemoteMsg::Opened { id, channel } => {
                    let Some(s) = self.remote.view.as_mut().filter(|s| s.id == id) else {
                        channel.close();
                        continue;
                    };
                    let (otx, orx) = unbounded::<Outgoing>();
                    let ch = channel.clone();
                    std::thread::spawn(move || {
                        while let Ok(first) = orx.recv() {
                            let mut batch = vec![first];
                            batch.extend(orx.try_iter());
                            let mut items = batch.into_iter().peekable();
                            while let Some(o) = items.next() {
                                // Mouse moves that piled up (a busy frame, a slow network): only the newest of a run is sent.
                                if is_move(&o) && items.peek().is_some_and(is_move) {
                                    continue;
                                }
                                let r = match o {
                                    Outgoing::Input(ev) => remote::send_input(&ch, &ev),
                                    Outgoing::Quality(q, fps) => remote::send_quality(&ch, q, fps),
                                    Outgoing::Screen(i) => remote::send_screen(&ch, i),
                                    Outgoing::Codec(c) => remote::send_codec_choice(&ch, c),
                                    Outgoing::Audio(on) => remote::send_listen(&ch, on),
                                    Outgoing::AppList => remote::send_app_list_request(&ch),
                                    Outgoing::AppPick(hwnd) => remote::send_app_pick(&ch, hwnd),
                                    Outgoing::AppSize(w, h) => remote::send_app_size(&ch, w, h),
                                    Outgoing::Bye => {
                                        remote::send_bye(&ch);
                                        return;
                                    }
                                };
                                if r.is_err() {
                                    return;
                                }
                            }
                        }
                    });
                    s.out = Some(otx);
                    s.channel = Some(channel);
                    if s.phase == Phase::Connecting {
                        s.phase = Phase::Waiting;
                    }
                }
                RemoteMsg::OpenFailed { id, error } => {
                    if let Some(s) = self.remote.view.as_mut().filter(|s| s.id == id) {
                        if s.retry.is_some() {
                            s.retry_next(ctx, &error);
                        } else {
                            s.phase = Phase::Ended(error);
                        }
                    }
                }
                RemoteMsg::Viewer { id, ev } => {
                    let Some(s) = self.remote.view.as_mut().filter(|s| s.id == id) else { continue };
                    let mut learnt: Option<(String, bool)> = None;
                    match ev {
                        ViewerEvent::Accepted { control, monitors, screen, apps, .. } => {
                            learnt = Some((s.peer_id.clone(), apps));
                            let (again, wanted) = (s.retry.take().is_some(), s.screen);
                            // A new session on the other PC starts at its list of apps: the one open is opened again from it.
                            if again && let Some(a) = &mut s.app {
                                (a.again, a.chosen, a.got_list, a.fresh) = (a.chosen.take(), None, false, false);
                            }
                            s.monitors = monitors;
                            s.screen = screen;
                            s.phase = Phase::Live;
                            s.control = control;
                            s.input_on = control && s.want_control;
                            // A session that came back starts from the host's defaults: give it my choices again.
                            if again && let Some(o) = &s.out {
                                let fps = if s.quality == remote::DATA_SAVER { 30 } else { s.fps_cap };
                                let _ = o.send(Outgoing::Quality(s.quality, fps));
                                if s.choice != CodecChoice::Auto {
                                    let _ = o.send(Outgoing::Codec(s.choice));
                                }
                                if wanted != screen && (wanted == -1 || usize::try_from(wanted).is_ok_and(|i| i < s.monitors.len())) {
                                    s.screen = wanted;
                                    let _ = o.send(Outgoing::Screen(wanted));
                                }
                            }
                        }
                        ViewerEvent::Control(on) => {
                            s.control = on;
                            s.input_on = on && s.want_control;
                            let name = s.name.clone();
                            if on {
                                self.toast(format!("{name} gave you back the mouse and keyboard"), ToastKind::Info);
                            } else {
                                self.toast(format!("{name} paused your mouse and keyboard: you can only watch"), ToastKind::Info);
                            }
                        }
                        // Dropped without anyone ending it: try again (also when a try fails); never connected: it's over.
                        ViewerEvent::Lost(reason) => {
                            if s.phase == Phase::Live || s.retry.is_some() {
                                s.retry_next(ctx, &reason);
                            } else {
                                s.end(ctx, reason);
                            }
                        }
                        // Said no, or stopped by either side: no reconnecting.
                        ViewerEvent::Denied(reason) | ViewerEvent::Ended(reason) => {
                            let reason = if reason == remote::APP_CLOSED { format!("The app was closed on {}", s.name) } else { reason };
                            s.end(ctx, reason)
                        }
                        ViewerEvent::Warning(w) => s.warning = w,
                        ViewerEvent::Apps(list) => {
                            let entries: Vec<AppEntry> = list.into_iter().map(|l| app_entry(ctx, l)).collect();
                            if let Some(a) = &mut s.app {
                                a.got_list = true;
                                let again = a.again.take().and_then(|prev| find_again(&entries, &prev.item)).map(|i| entries[i].clone());
                                a.list = entries;
                                if again.is_some() {
                                    s.pick_app(again);
                                }
                            }
                        }
                        ViewerEvent::Frame { .. } => {}
                    }
                    // Now it is known whether that PC can share one app (the "Single app" choice is greyed out when it can't).
                    if let Some((peer_id, apps)) = learnt
                        && let Some(p) = self.peer_mut(&peer_id)
                    {
                        p.single_app = Some(apps);
                    }
                }
                RemoteMsg::HostEnded { id, reason } => {
                    if self.remote.host.as_ref().is_some_and(|h| h.id == id) {
                        self.remote.host = None;
                        self.toast(reason, ToastKind::Info);
                    }
                }
            }
        }
        // A dropped session: when the wait is over, a new try (with a new id, so nothing from an older try counts).
        if let Some(r) = self.remote.view.as_ref().and_then(|s| s.retry.as_ref()) {
            if !r.started && Instant::now() >= r.at {
                let id = self.remote.next();
                if let Some(s) = self.remote.view.as_mut() {
                    s.id = id;
                    if let Some(r) = s.retry.as_mut() {
                        r.started = true;
                    }
                }
                self.open_view();
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        // Copy what changed on the other screen to the graphics card (only those parts). A whole
        // picture arrives already converted by the session thread; the lock is let go before uploading.
        let mut whole: Option<egui::ColorImage> = None;
        if let Some(s) = &mut self.remote.view {
            if let Ok(mut c) = s.canvas.lock()
                && c.width > 0
            {
                let size = [c.width as usize, c.height as usize];
                let take_all = c.resized || s.tex.is_none() || s.frame_size != size || c.dirty.len() > 48;
                if s.frame_size != size && !self.mobile && self.opts.screenshot.is_none() && s.app.is_none() {
                    s.fit = FIT_TRIES; // the first picture, or another monitor: the window takes its proportions
                }
                if take_all {
                    // (the demo, or a first picture the session thread hadn't made yet)
                    whole = Some(c.image.take().unwrap_or_else(|| egui::ColorImage::from_rgba_unmultiplied(size, &c.rgba)));
                    s.frame_size = size;
                } else if let Some(t) = &mut s.tex {
                    let stride = c.width as usize * 4;
                    for r in &c.dirty {
                        let mut px = Vec::with_capacity(r.w as usize * r.h as usize);
                        for y in r.y..r.y + r.h {
                            let a = y as usize * stride + r.x as usize * 4;
                            px.extend(c.rgba[a..a + r.w as usize * 4].chunks_exact(4).map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])));
                        }
                        let img = egui::ColorImage::new([r.w as usize, r.h as usize], px);
                        t.set_partial([r.x as usize, r.y as usize], img, egui::TextureOptions::LINEAR);
                    }
                }
                c.dirty.clear();
                c.resized = false;
                if s.codec != c.codec {
                    s.codec.clone_from(&c.codec);
                }
                if s.chip != c.chip {
                    s.chip.clone_from(&c.chip);
                }
                s.kind = c.kind;
                // The clipboards are shared while this session controls the PC.
                c.clip_on = s.share_clip && s.control && s.want_control;
                if s.host_codecs != c.host_codecs {
                    s.host_codecs.clone_from(&c.host_codecs);
                }
                let new = c.frames.saturating_sub(s.seen_frames);
                s.seen_frames = c.frames;
                if new > 0 && let Some(a) = &mut s.app {
                    a.fresh = true;
                }
                if !self.opts.demo {
                    for _ in 0..new.min(120) {
                        s.frames.push_back(Instant::now());
                    }
                    // Speed over the last 2 s, and the delay to the other PC.
                    if s.bytes.back().is_none_or(|(t, _)| t.elapsed() > Duration::from_millis(250)) {
                        s.bytes.push_back((Instant::now(), c.bytes));
                    }
                    s.rtt = c.rtt;
                }
            }
            if !self.opts.demo {
                while s.bytes.front().is_some_and(|(t, _)| t.elapsed() > Duration::from_secs(2)) {
                    s.bytes.pop_front();
                }
                s.mbps = match (s.bytes.front(), s.bytes.back()) {
                    (Some((t0, b0)), Some((t1, b1))) if t1.duration_since(*t0) >= Duration::from_millis(500) => {
                        (b1.saturating_sub(*b0) as f64 * 8.0 / 1e6 / t1.duration_since(*t0).as_secs_f64()) as f32
                    }
                    _ => 0.0,
                };
            }
            while !self.opts.demo && s.frames.front().is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                s.frames.pop_front();
            }
        }
        if let Some(img) = whole
            && let Some(s) = &mut self.remote.view
        {
            match &mut s.tex {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => s.tex = Some(ctx.load_texture("remote-screen", img, egui::TextureOptions::LINEAR)),
            }
        }
        // A request nobody answered.
        if self.remote.pending.as_ref().is_some_and(|p| p.at.elapsed() > ANSWER_WITHIN) {
            let p = self.remote.pending.take().unwrap();
            refuse(p.channel, "Nobody answered on that computer. Try again, or use its master password.");
            self.toast(format!("The request from {} expired.", p.name), ToastKind::Info);
        }
        if self.remote.pending.is_some() || self.remote.host.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    // --------------------------------------------------------------- host side

    /// Another computer asks to see (and control) this PC.
    pub(super) fn on_remote_request(
        &mut self,
        ctx: &egui::Context,
        from: lancc::protocol::HandshakeHello,
        ip: std::net::IpAddr,
        request: String,
        channel: RemoteChannel,
    ) {
        let req = RemoteRequest::parse(&request);
        let id = from.device_id.clone();
        let name = self.peer(&id).map(|p| p.name().to_string()).unwrap_or_else(|| {
            if from.name.trim().is_empty() { from.host.clone() } else { from.name.clone() }
        });
        let channel = Some(channel);
        let (h264, pyro, clip, app) = (req.wants_h264(), req.wants_pyrowave(), req.clip, req.app);
        if !cfg!(windows) || self.opts.demo {
            refuse(channel, "This device can't share its screen. Only Windows PCs can be seen and controlled.");
            return;
        }
        if !self.settings.remote_allowed {
            refuse(channel, "Remote control is turned off on that computer (Settings › Remote control).");
            return;
        }
        // The same computer asking again (after its window froze, was closed or lost the
        // connection) replaces its old session instead of being refused.
        if self.remote.host.as_ref().is_some_and(|h| h.peer_id == id)
            && let Some(old) = self.remote.host.take()
        {
            old.ctl.stop.store(true, Ordering::Relaxed);
        }
        if self.remote.pending.as_ref().is_some_and(|p| p.peer_id == id)
            && let Some(old) = self.remote.pending.take()
        {
            if let Some(c) = old.channel {
                c.close();
            }
        }
        if self.remote.host.is_some() || self.remote.pending.is_some() {
            refuse(channel, "That computer is already sharing its screen with another computer or answering another request. Try again later.");
            return;
        }
        if req.v < remote::STREAM_VERSION {
            refuse(channel, "Update LAN Command Chat on your device: remote control changed in revision 6.");
            return;
        }
        let locked = self.remote.tries.get(&id).is_some_and(|(_, until)| until.is_some_and(|u| Instant::now() < u));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        match remote::admit(&req, locked, &self.settings.remote_password, &self.settings.remote_totp, now, self.remote.totp_last) {
            remote::Admission::Ask => {}
            remote::Admission::Refuse { reason, wrong } => {
                if let Some(what) = wrong {
                    self.wrong_try(&id, &name, what);
                }
                refuse(channel, reason);
                return;
            }
            remote::Admission::Allow { totp_step } => {
                if totp_step.is_some() {
                    self.remote.totp_last = totp_step;
                }
                self.remote.tries.remove(&id);
                self.start_host(ctx, id, name, req.control, true, channel, (h264, pyro, clip, app));
                return;
            }
        }
        // Ask the person here.
        let verified = self.peer(&id).is_some_and(|p| p.rec.verified);
        let control = req.control;
        self.remote.pending = Some(PendingAsk {
            peer_id: id.clone(),
            name: name.clone(),
            ip: ip.to_string(),
            verified,
            control,
            h264,
            pyro,
            clip,
            app,
            channel,
            at: Instant::now(),
        });
        let focused = Self::window_focused(ctx);
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
        if !focused && self.settings.notifications {
            let what = if app {
                "wants to use an app on this PC"
            } else if control {
                "wants to see and control your screen"
            } else {
                "wants to see your screen"
            };
            self.notify(ctx, &name, &format!("{what}. Open LAN Command Chat to answer."), Some(&id));
        }
    }

    /// A wrong password or code: count it, and pause that device after too many.
    fn wrong_try(&mut self, id: &str, name: &str, what: &str) {
        let e = self.remote.tries.entry(id.to_string()).or_insert((0, None));
        e.0 += 1;
        if e.0 >= MAX_TRIES {
            *e = (0, Some(Instant::now() + LOCKOUT));
        }
        self.toast(format!("{name} tried to reach your screen with {what}."), ToastKind::Warn);
    }

    /// `(h264, pyro, clip, app)`: what the other PC can show besides JPEG, whether it shares its clipboard, and
    /// whether it wants one app of this PC ("Single app") instead of the screen.
    fn start_host(
        &mut self,
        ctx: &egui::Context,
        peer_id: String,
        name: String,
        control: bool,
        by_password: bool,
        channel: Option<RemoteChannel>,
        (h264, pyro, clip, app): (bool, bool, bool, bool),
    ) {
        let mut ctl = HostControl::with_monitors(control, platform::virtual_screen(), platform::monitors());
        // Video when the other PC can show it and the setting allows it (a failing encoder falls back to JPEG).
        ctl.video.store(h264 && self.settings.remote_video, Ordering::Relaxed);
        // PyroWave the same, when it can also run here; it comes first when both can.
        ctl.pyrowave.store(pyro && self.settings.remote_pyrowave && lancc::pyrowave::available(), Ordering::Relaxed);
        // The sound (sent only when the viewer asks) and, when the viewer can, the shared clipboard.
        ctl.audio = Some(lancc::audio::system_source());
        ctl.clipboard = clip.then(remote::system_clipboard);
        // This PC can list its windows; the viewer then shares one of them (a window of the list, after the permission).
        ctl.apps = Some(Arc::new(platform::SystemWindows));
        ctl.single_app = app;
        let id = self.remote.next();
        if let Some(channel) = channel {
            if let Err(e) = remote::accept(&channel, control, &ctl) {
                channel.close();
                self.toast(format!("Couldn't start sharing with {name}: {e}"), ToastKind::Warn);
                return;
            }
            let (tx, c, ctl2) = (self.remote.tx.clone(), ctx.clone(), ctl.clone());
            let _ = std::thread::Builder::new().name("remote-host".into()).spawn(move || {
                // Through the administrator helper when it runs (works in administrator windows too).
                let inject: Arc<dyn Fn(&InputEvent) + Send + Sync> = Arc::new(lancc::admin_input::inject);
                let mut grabber = platform::ScreenGrabber::new();
                // Fast capture from the graphics card (DXGI) when sharing one monitor; GDI otherwise.
                let reason = remote::run_host(channel, ctl2, move |area, max_w, out| grabber.grab_changes(area, max_w, out), inject);
                let _ = tx.send(RemoteMsg::HostEnded { id, reason });
                c.request_repaint();
            });
        }
        let what = if app {
            "is going to use one of your apps"
        } else if control {
            "is seeing and controlling your screen"
        } else {
            "is seeing your screen"
        };
        self.toast(format!("{name} {what}. Click Stop sharing in the red bar to end it."), ToastKind::Warn);
        if by_password && !Self::window_focused(ctx) && self.settings.notifications {
            self.notify(ctx, &name, &format!("Connected with the master password and {what}."), Some(&peer_id));
        }
        self.remote.host = Some(HostSession { id, peer_id, name, ctl, started: Instant::now() });
    }

    // ------------------------------------------------------------------ dialogs

    pub(super) fn draw_remote_ask(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some(ask) = self.remote.ask.as_mut() else { return };
        let peer = self.peers.iter().find(|p| p.rec.device_id == ask.peer_id);
        let name = peer.map(|p| p.name().to_string()).unwrap_or_default();
        // That PC announces two-step verification: the code is needed too.
        let two_fa = peer.is_some_and(|p| p.two_fa);
        // "Single app" needs a Windows PC that says in its announcement that it can (an older version says nothing);
        // a session that found out otherwise greys it out too.
        let (is_windows, announced, can_app) = peer.map_or((false, false, None), |p| (p.rec.os == "windows", p.announces_apps, p.single_app));
        let width = (ctx.content_rect().width() - 56.0).clamp(240.0, 500.0);
        let (mut go, mut close) = (false, false);
        let r = egui::Modal::new(Id::unique("remote-ask")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(RichText::new(format!("🖥 {name}'s screen")).family(bold_family()).size(19.0)).wrap());
            ui.add_space(8.0);
            if ui.radio(!ask.app && ask.control, "See the screen and use its mouse and keyboard").clicked() {
                (ask.app, ask.control) = (false, true);
            }
            if ui.radio(!ask.app && !ask.control, "Only see the screen").clicked() {
                (ask.app, ask.control) = (false, false);
            }
            let can = is_windows && announced && can_app != Some(false);
            let single = ui
                .add_enabled(can, egui::RadioButton::new(ask.app, "Single app…"))
                .on_hover_text("One app of that PC in a window of its own, with its mouse and keyboard")
                .on_disabled_hover_text(if is_windows { "Update LAN Command Chat on that PC to use this" } else { "Only Windows PCs can share one app" });
            if single.clicked() {
                (ask.app, ask.control) = (true, true);
            }
            ui.add_space(6.0);
            ui.checkbox(&mut ask.use_password, "Use the master password (no one needs to be there)");
            if ask.use_password {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut ask.password)
                        .password(true)
                        .hint_text(format!("Master password set on {name}"))
                        .desired_width(width)
                        .margin(Margin::symmetric(8, 6)),
                );
                // Enter after the password must not send the request before the code is typed.
                let to_code = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && two_fa && ask.code.is_empty();
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !to_code {
                    go = true;
                }
                let r = ui.add(
                    egui::TextEdit::singleline(&mut ask.code)
                        .hint_text(if two_fa {
                            "6-digit code from its authenticator app"
                        } else {
                            "6-digit code from its authenticator app (if it uses one)"
                        })
                        .char_limit(7)
                        .desired_width(width)
                        .margin(Margin::symmetric(8, 6)),
                );
                if to_code {
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = true;
                }
            }
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Without the password, the person at {name} gets a request and must click Allow. Only Windows PCs can share their screen."
                    ))
                    .size(12.5)
                    .color(pal.muted),
                )
                .wrap(),
            );
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ready = !ask.use_password || (!ask.password.is_empty() && (!two_fa || ask.code.chars().filter(char::is_ascii_digit).count() == 6));
                if ui.add_enabled_ui(ready, |ui| widgets::primary_button(ui, pal, "  Connect  ")).inner.clicked() {
                    go = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 30.0))).clicked() {
                    close = true;
                }
            });
        });
        if go {
            let ask = self.remote.ask.take().unwrap();
            let pw = (ask.use_password && !ask.password.is_empty()).then_some(ask.password.clone());
            if ask.use_password && pw.is_none() {
                self.remote.ask = Some(ask);
                return;
            }
            let code: String = ask.code.chars().filter(|c| c.is_ascii_digit()).collect();
            if ask.use_password && two_fa && code.len() != 6 {
                self.remote.ask = Some(ask); // that PC needs the code: stay in the dialog
                return;
            }
            let code = (ask.use_password && !code.is_empty()).then_some(code);
            self.start_view(ask.peer_id, ask.control, pw, code, ask.app);
        } else if close || r.should_close() {
            self.remote.ask = None;
        }
    }

    /// "X wants to see your screen" on the shared PC.
    pub(super) fn draw_remote_prompt(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some(p) = self.remote.pending.as_ref() else { return };
        let (name, ip, verified, control, app) = (p.name.clone(), p.ip.clone(), p.verified, p.control, p.app);
        let left = ANSWER_WITHIN.saturating_sub(p.at.elapsed()).as_secs();
        let width = (ctx.content_rect().width() - 56.0).clamp(240.0, 520.0);
        let mut answer: Option<Option<bool>> = None; // Some(Some(control)) = allow, Some(None) = deny
        egui::Modal::new(Id::unique("remote-prompt")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            let what = if app {
                "use an app on this PC"
            } else if control {
                "see and control your screen"
            } else {
                "see your screen"
            };
            ui.add(egui::Label::new(RichText::new(format!("🖥 {name} wants to {what}")).family(bold_family()).size(19.0)).wrap());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&ip).color(pal.muted));
                if verified {
                    widgets::pill(ui, "🛡 Verified", pal.ok, pal.ok.gamma_multiply(0.15));
                } else {
                    widgets::pill(ui, "Not verified", pal.warn, pal.warn.gamma_multiply(0.15));
                }
            });
            ui.add_space(6.0);
            let detail = if app {
                let keys = if control { " and can use your mouse and keyboard in it" } else { "" };
                format!("If you allow it, {name} sees the list of your open windows, then only the one app it picks (with its menus and dialogs){keys}.")
            } else if control {
                format!("If you allow it, {name} sees everything on your screen and can use your mouse and keyboard.")
            } else {
                format!("If you allow it, {name} sees everything on your screen.")
            };
            ui.add(egui::Label::new(RichText::new(detail).size(13.5)).wrap());
            ui.add(
                egui::Label::new(
                    RichText::new("A red bar at the top of the screen shows while it's on, with a Stop button. Only allow people you know.")
                        .size(12.5)
                        .color(pal.muted),
                )
                .wrap(),
            );
            ui.label(RichText::new(format!("No answer in {left} s means no.")).size(12.5).color(pal.muted));
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if control { "Allow control" } else { "Allow" };
                if ui
                    .add(
                        egui::Button::new(RichText::new(label).color(Color32::WHITE).family(bold_family()))
                            .fill(RED)
                            .corner_radius(CornerRadius::same(7))
                            .min_size(vec2(0.0, 32.0)),
                    )
                    .clicked()
                {
                    answer = Some(Some(control));
                }
                if control && ui.add(egui::Button::new("View only").min_size(vec2(0.0, 32.0))).clicked() {
                    answer = Some(Some(false));
                }
                if ui.add(egui::Button::new("Deny").min_size(vec2(0.0, 32.0))).clicked() {
                    answer = Some(None);
                }
            });
        });
        match answer {
            Some(Some(allow_control)) => {
                let p = self.remote.pending.take().unwrap();
                self.start_host(ctx, p.peer_id, p.name, allow_control, false, p.channel, (p.h264, p.pyro, p.clip, p.app));
            }
            Some(None) => {
                let p = self.remote.pending.take().unwrap();
                refuse(p.channel, "The person at that computer said no.");
                let _ = p.peer_id;
            }
            None => {}
        }
    }

    // ------------------------------------------------------- "you're shared" bar

    /// Red bar while this PC's screen is shared: in the window and floating on top of everything.
    pub(super) fn draw_host_bar(&mut self, ui: &mut Ui) {
        let Some(h) = &self.remote.host else {
            self.remote.host_bar = None; // closes the floating bar
            // Started from the bar just for that sharing (the setting is off): end it with it.
            if !self.settings.remote_admin_input && lancc::admin_input::state() == lancc::admin_input::State::On {
                lancc::admin_input::stop();
            }
            return;
        };
        let control = h.ctl.control.load(Ordering::Relaxed);
        // "Allow admin windows": while a window running as administrator blocks remote control.
        let admin = if !control || !h.ctl.admin_in_front.load(Ordering::Relaxed) {
            0u8
        } else {
            match lancc::admin_input::state() {
                lancc::admin_input::State::On => 0,
                lancc::admin_input::State::Starting => 2,
                _ => 1,
            }
        };
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        let secs = h.started.elapsed().as_secs();
        let text = match h.ctl.shared_app() {
            Some(app) if app.is_empty() => format!("● {} is choosing an app on this PC · {:02}:{:02}", h.name, secs / 60, secs % 60),
            Some(app) => format!("● Sharing {app} with {} · {:02}:{:02}", h.name, secs / 60, secs % 60),
            None => format!(
                "● {} is {} your screen · {:02}:{:02}",
                h.name,
                if control { "controlling" } else { "seeing" },
                secs / 60,
                secs % 60
            ),
        };
        let mut clicks = (false, false, false); // (toggle control, stop, allow admin windows)
        let bar = |ui: &mut Ui, clicks: &mut (bool, bool, bool)| {
            ui.horizontal_centered(|ui| {
                ui.add(egui::Label::new(RichText::new(&text).color(Color32::WHITE).family(bold_family()).size(14.0)).truncate());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("■ Stop sharing").color(RED).family(bold_family()))
                                .fill(Color32::WHITE)
                                .corner_radius(CornerRadius::same(6)),
                        )
                        .clicked()
                    {
                        clicks.1 = true;
                    }
                    let t = if control { "Pause control" } else { "Allow control" };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(t).color(Color32::WHITE))
                                .fill(Color32::from_rgb(0x9b, 0x15, 0x15))
                                .stroke(Stroke::new(1.0, Color32::WHITE))
                                .corner_radius(CornerRadius::same(6)),
                        )
                        .clicked()
                    {
                        clicks.0 = true;
                    }
                    if admin != 0 {
                        let t = if admin == 2 { "Asking Windows…" } else { "🛡 Allow admin windows" };
                        if ui
                            .add_enabled(
                                admin == 1,
                                egui::Button::new(RichText::new(t).color(Color32::WHITE))
                                    .fill(Color32::from_rgb(0x9b, 0x15, 0x15))
                                    .stroke(Stroke::new(1.0, Color32::WHITE))
                                    .corner_radius(CornerRadius::same(6)),
                            )
                            .on_hover_text("A window running as administrator is in front, and Windows ignores remote mouse and keyboard there. Windows asks you once, then it works.")
                            .clicked()
                        {
                            clicks.2 = true;
                        }
                    }
                });
            });
        };
        egui::Panel::top("remote-host-bar")
            .exact_size(40.0)
            .frame(egui::Frame::new().fill(RED).inner_margin(Margin::symmetric(14, 0)))
            .show(ui, |ui| bar(ui, &mut clicks));
        // The same bar floating above every window (a native window with its own thread), so it's
        // seen and works even with the app minimized or busy.
        if cfg!(windows) && !self.mobile && self.opts.screenshot.is_none() {
            let floating = self.remote.host_bar.get_or_insert_with(lancc::hostbar::HostBar::show);
            floating.update(&text, control, admin);
            let (t, s, a) = floating.take_clicks();
            clicks.0 |= t;
            clicks.1 |= s;
            clicks.2 |= a;
        }
        if clicks.2 && admin == 1 {
            if self.opts.demo {
                self.toast("Demo mode: Windows would now ask for administrator permission.", ToastKind::Info);
            } else {
                lancc::admin_input::start(); // Windows asks for permission (on its own thread)
            }
        }
        if clicks.1
            && let Some(h) = self.remote.host.take()
        {
            h.ctl.stop.store(true, Ordering::Relaxed);
            self.toast("You stopped sharing your screen.", ToastKind::Info);
        } else if clicks.0
            && let Some(h) = &self.remote.host
        {
            h.ctl.control.store(!control, Ordering::Relaxed);
        }
    }

    // ------------------------------------------------------------- the live view

    pub(super) fn draw_remote_view(&mut self, ui: &mut Ui, pal: &Palette) {
        let ctx = ui.ctx().clone();
        let mobile = self.mobile;
        let modal_open = self.any_modal();
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::BrowserBack)) {
            self.stop_view(&ctx);
            return;
        }
        // Files dropped on the window go to the chat of the PC being watched (in any phase).
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty()
            && let Some((peer, pc)) = self.remote.view.as_ref().map(|s| (s.peer_id.clone(), s.name.clone()))
        {
            for path in dropped {
                self.send_file_to_peer(&peer, &pc, path);
            }
        }
        let Some(s) = self.remote.view.as_mut() else { return };
        let live = s.phase == Phase::Live;
        // "Single app" on a PC lives in a window of its own, with a thin bar instead of the full toolbar.
        let windowed = s.app.is_some() && !mobile;
        // (Choosing an app, or waiting for its first picture: the keys belong to the list's search box.)
        let showing = s.app.as_ref().is_none_or(|a| a.chosen.is_some() && a.fresh);
        let capturing = live && s.control && s.input_on && !modal_open && s.retry.is_none() && showing;

        // Keyboard → the other computer (taken out before any button here can react to it).
        if capturing && s.typing.is_none() {
            let mut keys = Vec::new();
            ctx.input_mut(|i| {
                i.events.retain(|e| match e {
                    Event::Key { key, pressed, modifiers, .. } => {
                        if *pressed && let Some(ev) = key_input(*key, *modifiers) {
                            keys.push(ev);
                        }
                        false
                    }
                    Event::Text(t) => {
                        keys.push(InputEvent::Text { text: t.clone() });
                        false
                    }
                    Event::Copy => {
                        keys.push(ctrl_key(0x43));
                        false
                    }
                    Event::Cut => {
                        keys.push(ctrl_key(0x58));
                        false
                    }
                    Event::Paste(_) | Event::PasteImage(_) => {
                        keys.push(ctrl_key(0x56));
                        false
                    }
                    Event::Ime(_) => false,
                    _ => true,
                })
            });
            for k in keys {
                s.send(k);
            }
        }

        let (top, bottom) = if mobile { super::mobile::screen_insets(&ctx) } else { (0.0, 0.0) };
        if top > 0.5 {
            egui::Panel::top("remote-safe-top").exact_size(top).frame(egui::Frame::new().fill(pal.topbar)).show(ui, |_| {});
        }
        if bottom > 0.5 {
            egui::Panel::bottom("remote-safe-bottom").exact_size(bottom).frame(egui::Frame::new().fill(pal.panel)).show(ui, |_| {});
        }

        // Toolbar: every control stays visible; on narrow screens (phones) it wraps onto more rows.
        let (mut stop, mut again, mut cancel) = (false, false, false);
        let fps = s.frames.len() / 2;
        let bar_h = egui::Panel::top("remote-toolbar")
            .frame(
                egui::Frame::new()
                    .fill(pal.panel)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(if windowed { Margin::symmetric(8, 4) } else { Margin::symmetric(10, 8) }),
            )
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, if windowed { 4.0 } else { 8.0 });
                if windowed {
                    ui.horizontal(|ui| {
                        let stop_button = egui::Button::new(RichText::new("■ Stop").color(Color32::WHITE).family(bold_family()))
                            .fill(if live { RED } else { pal.accent })
                            .corner_radius(CornerRadius::same(6));
                        if ui.add(stop_button).clicked() {
                            stop = true;
                        }
                        if !live {
                            let status = match &s.phase {
                                Phase::Connecting => "connecting…",
                                Phase::Waiting if s.with_password => "checking the password…",
                                Phase::Waiting => "waiting for Allow…",
                                _ => "ended",
                            };
                            ui.label(RichText::new(status).size(12.5).color(pal.muted));
                            return;
                        }
                        if s.app.as_ref().is_some_and(|a| a.chosen.is_some()) && ui.button("↩ Change app").on_hover_text("Back to the list of apps").clicked() {
                            s.pick_app(None);
                        }
                        if s.control && s.input_on && ui.button("Type…").on_hover_text("Type or paste text to send").clicked() {
                            s.typing = if s.typing.is_some() { None } else { Some(String::new()) };
                        }
                        quality_menu(ui, s);
                        if ui.add(egui::Button::new("Stats").selected(s.stats)).on_hover_text("Show speed, codec, size and delay over the picture").clicked() {
                            s.stats = !s.stats;
                        }
                        if let Some(on) = sound_and_clipboard(ui, s, pal) {
                            self.settings.remote_audio = on; // remembered for the next sessions, and the next runs
                            let _ = self.store.save_settings(&self.settings);
                        }
                    });
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    let stop_label = if live || s.phase == Phase::Waiting || s.phase == Phase::Connecting { "■ Stop" } else { "← Back" };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(stop_label).color(Color32::WHITE).family(bold_family()))
                                .fill(if live { RED } else { pal.accent })
                                .corner_radius(CornerRadius::same(7))
                                .min_size(vec2(0.0, 32.0)),
                        )
                        .clicked()
                    {
                        stop = true;
                    }
                    let status = match &s.phase {
                        Phase::Connecting => "connecting…".to_string(),
                        Phase::Waiting if s.with_password => "checking the password…".to_string(),
                        Phase::Waiting => "waiting for Allow…".to_string(),
                        Phase::Live => format!("{fps} fps"),
                        Phase::Ended(_) => "ended".to_string(),
                    };
                    ui.label(RichText::new(&s.name).family(bold_family()).size(15.0).color(pal.text));
                    if live {
                        // Fixed width, so going from 9 to 10 fps doesn't push the buttons along.
                        let how = if s.codec.is_empty() { "JPEG" } else { s.codec.as_str() };
                        ui.add_sized(
                            [58.0, 20.0],
                            egui::Label::new(RichText::new(format!("{fps:>3} fps")).size(12.0).monospace().color(pal.muted)),
                        )
                        .on_hover_text(how);
                        codec_menu(ui, s, mobile);
                    } else {
                        ui.label(RichText::new(status).size(12.5).color(pal.muted));
                    }
                    if !live {
                        return;
                    }
                    if s.app.as_ref().is_some_and(|a| a.chosen.is_some()) && ui.button("↩ Change app").on_hover_text("Back to the list of apps").clicked() {
                        s.pick_app(None);
                    }
                    if s.zoom > 1.01 && ui.button(format!("⤢ Fit ({:.0}×)", s.zoom)).on_hover_text("Show the whole screen again").clicked() {
                        s.zoom = 1.0;
                        s.pan = egui::Vec2::ZERO;
                    }
                    if s.control {
                        let t = match (mobile, s.input_on) {
                            (true, true) => "Control: on",
                            (true, false) => "Control: off",
                            (false, true) => "Mouse & keyboard: on",
                            (false, false) => "Mouse & keyboard: off",
                        };
                        if ui
                            .add(egui::Button::new(t).selected(s.input_on).min_size(vec2(0.0, 30.0)))
                            .on_hover_text("Send your mouse and keyboard to the other computer")
                            .clicked()
                        {
                            s.input_on = !s.input_on;
                            s.want_control = s.input_on;
                        }
                    } else {
                        widgets::pill(ui, "View only", pal.muted, pal.surface);
                    }
                    if s.control && s.input_on {
                        if mobile {
                            if ui.add(egui::Button::new("Right-click").selected(s.right_next)).on_hover_text("The next tap is a right click").clicked() {
                                s.right_next = !s.right_next;
                            }
                            if ui.button("▲").on_hover_text("Scroll up").clicked() {
                                s.send(InputEvent::Wheel { dy: 3.0, dx: 0.0 });
                            }
                            if ui.button("▼").on_hover_text("Scroll down").clicked() {
                                s.send(InputEvent::Wheel { dy: -3.0, dx: 0.0 });
                            }
                        }
                        if ui.button("Type…").on_hover_text("Type or paste text to send").clicked() {
                            s.typing = if s.typing.is_some() { None } else { Some(String::new()) };
                            grow_for_typing(s, ui.ctx(), mobile);
                        }
                        ui.menu_button("Keys ▾", |ui| {
                            if ui.button("⊞ Start (Windows key)").clicked() {
                                s.key(0x5B, false, false, false, false);
                                ui.close();
                            }
                            if ui.button("Alt+Tab").clicked() {
                                s.key(0x09, false, false, true, false);
                                ui.close();
                            }
                            if ui.button("Task Manager (Ctrl+Shift+Esc)").clicked() {
                                s.key(0x1B, true, true, false, false);
                                ui.close();
                            }
                            if ui.button("Esc").clicked() {
                                s.key(0x1B, false, false, false, false);
                                ui.close();
                            }
                            if ui.button("Enter").clicked() {
                                s.key(0x0D, false, false, false, false);
                                ui.close();
                            }
                        });
                    }
                    if s.monitors.len() > 1 {
                        let label = |i: i32| match i {
                            -1 => "All screens".to_string(),
                            0 => "Screen 1 (main)".to_string(),
                            i => format!("Screen {}", i + 1),
                        };
                        let before = s.screen;
                        egui::ComboBox::from_id_salt("remote-screen")
                            .selected_text(label(s.screen))
                            .show_ui(ui, |ui| {
                                for i in 0..s.monitors.len() as i32 {
                                    let m = s.monitors[i as usize];
                                    ui.selectable_value(&mut s.screen, i, format!("{} · {}×{}", label(i), m.w, m.h));
                                }
                                ui.selectable_value(&mut s.screen, -1, label(-1));
                            });
                        if s.screen != before {
                            s.zoom = 1.0;
                            s.pan = egui::Vec2::ZERO;
                            if let Some(o) = &s.out {
                                let _ = o.send(Outgoing::Screen(s.screen));
                            }
                        }
                    }
                    quality_menu(ui, s);
                    if ui.add(egui::Button::new("Stats").selected(s.stats).min_size(vec2(0.0, 30.0))).on_hover_text("Show speed, codec, size and delay over the picture").clicked() {
                        s.stats = !s.stats;
                    }
                    if let Some(on) = sound_and_clipboard(ui, s, pal) {
                        self.settings.remote_audio = on; // remembered for the next sessions, and the next runs
                        let _ = self.store.save_settings(&self.settings);
                    }
                    if !mobile && ui.add(egui::Button::new("⛶ Full screen").selected(s.fullscreen)).clicked() {
                        s.fullscreen = !s.fullscreen;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(s.fullscreen));
                    }
                });
            })
            .response
            .rect
            .height();

        // "Type text" box: a panel under the picture (the window grows by its height, so the picture
        // keeps its size); in full screen a floating bar over the bottom of the picture instead.
        if live && s.typing.is_some() {
            let mut send_text = None;
            let mut keys: Vec<u16> = Vec::new();
            let mut close = false;
            if s.fullscreen && !mobile {
                egui::Window::new("remote-type-bar")
                    .title_bar(false)
                    .anchor(egui::Align2::CENTER_BOTTOM, vec2(0.0, -14.0))
                    .resizable(true)
                    .default_size(vec2(620.0, 92.0))
                    .min_size(vec2(320.0, 70.0))
                    .frame(
                        egui::Frame::new()
                            .fill(pal.panel)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(10))
                            .shadow(egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(90) })
                            .inner_margin(Margin::symmetric(10, 8)),
                    )
                    .show(&ctx, |ui| {
                        let t = s.typing.as_mut().unwrap();
                        let id = Id::unique("remote-type-text");
                        // Enter types the text; Shift+Enter adds a line.
                        let enter = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                        ui.horizontal_top(|ui| {
                            let w = (ui.available_width() - 120.0).max(120.0);
                            let h = ui.available_height().max(34.0);
                            ui.add_sized(
                                [w, h],
                                egui::TextEdit::multiline(t)
                                    .id(id)
                                    .hint_text("Text to type on the other computer")
                                    .margin(Margin::symmetric(8, 6)),
                            );
                            ui.vertical(|ui| {
                                if (ui.button("Type it").clicked() || enter) && !t.is_empty() {
                                    send_text = Some(std::mem::take(t));
                                }
                                ui.horizontal(|ui| {
                                    if ui.button("↵").on_hover_text("Enter").clicked() {
                                        keys.push(0x0D);
                                    }
                                    if ui.button("⌫").on_hover_text("Backspace").clicked() {
                                        keys.push(0x08);
                                    }
                                    if ui.button("✕").on_hover_text("Close").clicked() {
                                        close = true;
                                    }
                                });
                            });
                        });
                    });
            } else {
                let panel = egui::Panel::bottom("remote-type")
                    .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin::symmetric(10, 8)))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let t = s.typing.as_mut().unwrap();
                            let w = (ui.available_width() - if mobile { 190.0 } else { 260.0 }).max(120.0);
                            let r = ui.add(
                                egui::TextEdit::singleline(t)
                                    .hint_text("Text to type on the other computer")
                                    .desired_width(w)
                                    .margin(Margin::symmetric(8, 6)),
                            );
                            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            if (ui.button("Type it").clicked() || enter) && !t.is_empty() {
                                send_text = Some(std::mem::take(t));
                            }
                            if enter {
                                r.request_focus();
                            }
                            if ui.button("↵").on_hover_text("Enter").clicked() {
                                keys.push(0x0D);
                            }
                            if ui.button("⌫").on_hover_text("Backspace").clicked() {
                                keys.push(0x08);
                            }
                            if ui.button("✕").on_hover_text("Close").clicked() {
                                close = true;
                            }
                        });
                    });
                s.type_h = panel.response.rect.height();
            }
            if let Some(text) = send_text {
                s.send(InputEvent::Text { text });
            }
            for k in keys {
                s.key(k, false, false, false, false);
            }
            if close {
                s.typing = None;
                grow_for_typing(s, &ctx, mobile);
            }
        }

        // The other screen
        egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::from_gray(16))).show(ui, |ui| {
            let avail = ui.max_rect();
            s.area = avail.size();
            let phase = s.phase.clone();
            let tex_id = s.tex.as_ref().map(|t| t.id());
            // "Single app": the list of apps while none is shown (and a spinner until the chosen one's first picture).
            if phase == Phase::Live && !showing {
                draw_app_picker(ui, s, pal);
                return;
            }
            match (&phase, tex_id) {
                (Phase::Live, Some(tex_id)) => {
                    let [w, h] = [s.frame_size[0].max(1) as f32, s.frame_size[1].max(1) as f32];
                    let fit = (avail.width() / w).min(avail.height() / h);
                    // Two fingers zoom in and move around (phones and touch screens).
                    if let Some(mt) = ui.input(|i| i.multi_touch()) {
                        s.pinching = true;
                        let old = s.zoom;
                        s.zoom = (s.zoom * mt.zoom_delta).clamp(1.0, 8.0);
                        let k = s.zoom / old;
                        let center = avail.center() + s.pan;
                        // Keep the spot between the fingers where it is while zooming.
                        s.pan = (mt.center_pos - avail.center()) - (mt.center_pos - center) * k + mt.translation_delta;
                    } else if !ui.input(|i| i.any_touches()) {
                        s.pinching = false;
                    }
                    let size = vec2(w * fit * s.zoom, h * fit * s.zoom);
                    let room = ((size - avail.size()) / 2.0).max(egui::Vec2::ZERO);
                    s.pan = s.pan.clamp(-room, room);
                    let rect = if mobile && s.zoom <= 1.01 {
                        // Phone: the picture at the top, the space below it is a touchpad.
                        Rect::from_min_size(Pos2::new(avail.center().x - size.x / 2.0, avail.top()), size)
                    } else {
                        Rect::from_center_size(avail.center() + s.pan, size)
                    };
                    ui.allocate_rect(avail, egui::Sense::click_and_drag());
                    let painter = ui.painter_at(avail);
                    let touch = mobile || ui.input(|i| i.any_touches());
                    // The free space around the picture works like a laptop touchpad.
                    if capturing && touch {
                        let below = Rect::from_min_max(Pos2::new(avail.left(), rect.bottom()), avail.max);
                        if below.height() > 70.0 {
                            let pad = below.shrink(10.0);
                            let active = s.pad.is_some();
                            painter.rect_filled(pad, CornerRadius::same(14), Color32::from_gray(if active { 40 } else { 28 }));
                            painter.text(
                                pad.center(),
                                egui::Align2::CENTER_CENTER,
                                "Touchpad\nslide to move the pointer · tap to click\nhold, then slide, to drag",
                                egui::FontId::proportional(14.0),
                                Color32::from_gray(150),
                            );
                        }
                    }
                    painter.image(tex_id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    // Why it's stuck over there (UAC prompt, lock screen, administrator window).
                    if let Some(w) = &s.warning {
                        let galley = ui.painter().layout(
                            format!("⚠  {w}"),
                            egui::FontId::proportional(14.0),
                            Color32::from_rgb(0x1f, 0x1a, 0x00),
                            (avail.width() - 80.0).clamp(200.0, 720.0),
                        );
                        let size = galley.size() + vec2(28.0, 18.0);
                        let r = Rect::from_min_size(Pos2::new(avail.center().x - size.x / 2.0, avail.top() + 12.0), size);
                        painter.rect_filled(r, CornerRadius::same(10), Color32::from_rgb(0xfb, 0xbf, 0x24));
                        painter.galley(r.min + vec2(14.0, 9.0), galley, Color32::BLACK);
                    }
                    // Statistics over the picture (small, top left).
                    if s.stats {
                        let delay = match s.rtt {
                            Some(d) if d.as_millis() == 0 => "ping <1 ms".to_string(),
                            Some(d) => format!("ping {} ms", d.as_millis()),
                            None => "ping …".to_string(),
                        };
                        let how = if s.chip.is_empty() { "JPEG" } else { s.chip.as_str() };
                        let text = format!("{fps} fps · {:.1} Mbit/s · {how} · {}×{} · {delay}", s.mbps, s.frame_size[0], s.frame_size[1]);
                        let galley = painter.layout_no_wrap(text, egui::FontId::monospace(12.0), Color32::WHITE);
                        let r = Rect::from_min_size(avail.left_top() + vec2(8.0, 8.0), galley.size() + vec2(14.0, 8.0));
                        painter.rect_filled(r, CornerRadius::same(6), Color32::from_black_alpha(160));
                        painter.galley(r.min + vec2(7.0, 4.0), galley, Color32::WHITE);
                    }
                    // The connection dropped: the last picture stays, dimmed, while it is tried again.
                    if let Some(r) = &s.retry {
                        painter.rect_filled(avail, 0.0, Color32::from_black_alpha(150));
                        painter.text(
                            avail.center() - vec2(0.0, 26.0),
                            egui::Align2::CENTER_CENTER,
                            format!("Reconnecting… ({}/{})", r.n, remote::RECONNECT_WAITS.len()),
                            egui::FontId::new(22.0, bold_family()),
                            Color32::WHITE,
                        );
                        if ui.put(Rect::from_center_size(avail.center() + vec2(0.0, 22.0), vec2(110.0, 32.0)), egui::Button::new("Cancel")).clicked() {
                            cancel = true;
                        }
                    }
                    if capturing {
                        if ui.rect_contains_pointer(rect) {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                        }
                        pointer_to_remote(s, ui, avail, rect.intersect(avail), rect, touch);
                        // Where the pointer is on the other screen (shown at once, before the picture catches up).
                        if touch && let Some((x, y)) = s.last_pos {
                            let c = rect.min + vec2(x * rect.width(), y * rect.height());
                            painter.circle_stroke(c, 9.0, Stroke::new(3.0, Color32::from_black_alpha(160)));
                            painter.circle_stroke(c, 9.0, Stroke::new(1.5, Color32::WHITE));
                        }
                        if s.pad.is_some() {
                            ui.ctx().request_repaint_after(Duration::from_millis(50));
                        }
                    }
                }
                (Phase::Ended(reason), _) => {
                    let reason = reason.clone();
                    ui.vertical_centered(|ui| {
                        ui.add_space(avail.height() * 0.3);
                        ui.label(RichText::new("The remote session ended").family(bold_family()).size(18.0).color(Color32::WHITE));
                        ui.add_space(6.0);
                        ui.add(egui::Label::new(RichText::new(reason).size(14.0).color(Color32::from_gray(200))).wrap());
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 260.0).max(0.0) / 2.0);
                            if widgets::primary_button(ui, pal, "  Connect again  ").clicked() {
                                again = true;
                            }
                            if ui.add(egui::Button::new("Back to the chat").min_size(vec2(0.0, 30.0))).clicked() {
                                stop = true;
                            }
                        });
                    });
                }
                _ => {
                    let text = match &phase {
                        Phase::Connecting => format!("Connecting to {}…", s.name),
                        Phase::Waiting if s.with_password => "Checking the master password…".to_string(),
                        Phase::Waiting => format!("Waiting for the person at {} to click Allow…", s.name),
                        _ => "Waiting for the first picture…".to_string(),
                    };
                    ui.vertical_centered(|ui| {
                        ui.add_space(avail.height() * 0.35);
                        ui.add(egui::Spinner::new().size(28.0).color(pal.accent));
                        ui.add_space(10.0);
                        ui.label(RichText::new(text).size(15.0).color(Color32::from_gray(220)));
                    });
                }
            }
        });

        if windowed {
            app_window_size(s, &ctx, bar_h);
        }
        if !mobile && self.opts.screenshot.is_none() {
            s.fit_window(&ctx);
        }
        // Dragging files over the window: they will go to that PC's chat.
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("remote-drop-overlay")));
            let r = ctx.content_rect();
            painter.rect_filled(r, 0.0, Color32::from_black_alpha(150));
            painter.rect_stroke(r.shrink(40.0), 18.0, Stroke::new(3.0, pal.accent), egui::StrokeKind::Inside);
            painter.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                format!("Drop to send to {}", s.name),
                egui::FontId::new(26.0, bold_family()),
                Color32::WHITE,
            );
        }
        if again {
            let (peer, control) = (s.peer_id.clone(), s.want_control);
            s.restore_window(&ctx);
            self.remote.view = None;
            self.ask_remote(peer);
            if let Some(a) = &mut self.remote.ask {
                a.control = control;
            }
        } else if stop {
            self.stop_view(&ctx);
        } else if cancel {
            // Gives up reconnecting: the old tries' answers are ignored from now on.
            let id = self.remote.next();
            if let Some(s) = self.remote.view.as_mut() {
                s.id = id;
                s.end(&ctx, "Reconnecting was cancelled.".into());
            }
        }
    }
}

/// The picture quality and frame-rate menus.
fn quality_menu(ui: &mut Ui, s: &mut ViewSession) {
    let names = ["Fast", "Balanced", "Sharp", "Data saver"];
    let before = (s.quality, s.fps_cap);
    egui::ComboBox::from_id_salt("remote-quality")
        .selected_text(names[s.quality as usize])
        .show_ui(ui, |ui| {
            for (i, n) in names.iter().enumerate() {
                let r = ui.selectable_value(&mut s.quality, i as u8, *n);
                if i as u8 == remote::DATA_SAVER {
                    r.on_hover_text("30 fps, about 3 Mbit/s, pictures no wider than 1920: for slow or metered networks");
                }
            }
        });
    // Frame-rate limit: Data saver always uses 30.
    let saver = s.quality == remote::DATA_SAVER;
    ui.add_enabled_ui(!saver, |ui| {
        egui::ComboBox::from_id_salt("remote-fps")
            .width(70.0)
            .selected_text(format!("{} fps", if saver { 30 } else { s.fps_cap }))
            .show_ui(ui, |ui| {
                for n in [60, 30] {
                    ui.selectable_value(&mut s.fps_cap, n, format!("{n} fps"));
                }
            });
    })
    .response
    .on_hover_text("The most pictures per second the other computer sends");
    if (s.quality, s.fps_cap) != before
        && let Some(o) = &s.out
    {
        let _ = o.send(Outgoing::Quality(s.quality, if saver { 30 } else { s.fps_cap }));
    }
}

/// The other PC's sound button and the shared-clipboard switch. Gives the new sound setting when it was clicked.
fn sound_and_clipboard(ui: &mut Ui, s: &mut ViewSession, pal: &Palette) -> Option<bool> {
    let (audio_on, host_audio, host_clip) = {
        let c = s.canvas.lock().unwrap();
        (c.audio_on, c.host_audio, c.host_clip)
    };
    let mut toggled = None;
    if host_audio {
        let (icon, tip) = if audio_on {
            ("🔊", "Sound from the other computer: on (click to turn it off)")
        } else {
            ("🔇", "Sound from the other computer: off (click to turn it on)")
        };
        if ui.add(egui::Button::new(icon).min_size(vec2(0.0, 30.0))).on_hover_text(tip).clicked() {
            s.canvas.lock().unwrap().audio_on = !audio_on;
            if let Some(o) = &s.out {
                let _ = o.send(Outgoing::Audio(!audio_on));
            }
            toggled = Some(!audio_on);
        }
    } else {
        ui.label(RichText::new("No audio from this PC").size(12.0).color(pal.muted));
    }
    if host_clip && s.control {
        let tip = "While you control the other computer, what you copy on one is ready to paste on the other (text and pictures)";
        if ui.add(egui::Button::new("Share clipboard").selected(s.share_clip).min_size(vec2(0.0, 30.0))).on_hover_text(tip).clicked() {
            s.share_clip = !s.share_clip;
        }
    }
    toggled
}

/// "Single app": the list of the other PC's apps to choose from (search, Refresh), or a spinner while the
/// chosen app's first picture is on its way.
fn draw_app_picker(ui: &mut Ui, s: &mut ViewSession, pal: &Palette) {
    let Some(a) = s.app.as_mut() else { return };
    if let Some(c) = &a.chosen {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.35);
            ui.add(egui::Spinner::new().size(28.0).color(pal.accent));
            ui.add_space(10.0);
            ui.label(RichText::new(format!("Opening {}…", c.item.title)).size(15.0).color(Color32::from_gray(220)));
        });
        return;
    }
    let (mut picked, mut refresh) = (None, false);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let w = (ui.available_width() - 120.0).max(80.0);
        ui.add(egui::TextEdit::singleline(&mut a.search).hint_text("Search apps").desired_width(w).margin(Margin::symmetric(8, 6)));
        refresh = ui.button("⟳ Refresh").on_hover_text("Read the list of apps again").clicked();
    });
    ui.add_space(6.0);
    let q = a.search.trim().to_lowercase();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let mut any = false;
        for e in a.list.iter().filter(|e| q.is_empty() || e.item.title.to_lowercase().contains(&q) || e.item.exe.to_lowercase().contains(&q)) {
            any = true;
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), egui::Sense::click());
            let painter = ui.painter();
            if resp.hovered() {
                painter.rect_filled(rect.shrink2(vec2(8.0, 1.0)), CornerRadius::same(8), pal.accent_soft);
            }
            let icon = Rect::from_min_size(rect.left_center() + vec2(18.0, -16.0), vec2(32.0, 32.0));
            match &e.tex {
                Some(t) => painter.image(t.id(), icon, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE),
                None => painter.rect_filled(icon.shrink(4.0), CornerRadius::same(6), pal.surface),
            };
            let program = e.item.exe.strip_suffix(".exe").unwrap_or(&e.item.exe);
            let note = if e.item.min { format!("{program} · minimized") } else { format!("{program} · {}×{}", e.item.w, e.item.h) };
            let x = icon.right() + 12.0;
            let clip = Rect::from_min_max(Pos2::new(x, rect.top()), Pos2::new(rect.right() - 16.0, rect.bottom()));
            let painter = ui.painter_at(clip);
            painter.text(Pos2::new(x, rect.top() + 7.0), egui::Align2::LEFT_TOP, &e.item.title, egui::FontId::new(14.0, bold_family()), pal.text);
            painter.text(Pos2::new(x, rect.top() + 26.0), egui::Align2::LEFT_TOP, note, egui::FontId::proportional(12.0), pal.muted);
            if resp.clicked() {
                picked = Some(e.clone());
            }
        }
        if !any {
            let note = if !a.got_list {
                "Waiting for the list of apps…"
            } else if a.list.is_empty() {
                "No app to share right now."
            } else {
                "No app matches."
            };
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(note).color(pal.muted)));
        }
    });
    if refresh && let Some(o) = &s.out {
        let _ = o.send(Outgoing::AppList);
    }
    if picked.is_some() {
        s.pick_app(picked);
    }
}

/// "Single app" in its own window: the window takes the size of the other PC's window when the first picture
/// arrives (the pixels count as points, kept inside the screen); after that, a new size the person gives the
/// window is passed on to the other PC's window.
fn app_window_size(s: &mut ViewSession, ctx: &egui::Context, bar_h: f32) {
    let Some(a) = &mut s.app else { return };
    let inner = ctx.content_rect().size();
    let picture = vec2(inner.x, (inner.y - bar_h).max(0.0));
    if a.size_pending && a.fresh && s.frame_size[0] > 1 {
        a.size_pending = false;
        let want = vec2(s.frame_size[0] as f32, s.frame_size[1] as f32);
        let ppp = ctx.pixels_per_point();
        let vp = ctx.input(|i| i.viewport().clone());
        let deco = vp.outer_rect.zip(vp.inner_rect).map(|(o, i)| o.size() - i.size()).unwrap_or(vec2(16.0, 39.0));
        let work = vp
            .outer_rect
            .and_then(|o| platform::work_area_at((o.center().x * ppp) as i32, (o.center().y * ppp) as i32))
            .map(|(_, _, w, h)| vec2(w as f32, h as f32) / ppp);
        let mut size = want;
        if let Some(w) = work {
            let room = vec2(w.x - deco.x, w.y - deco.y - bar_h).max(vec2(1.0, 1.0));
            size *= (room.x / want.x).min(room.y / want.y).min(1.0);
        }
        let target = vec2(size.x.round().max(1.0), size.y.round().max(1.0) + bar_h.round());
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
        a.settling = Some((target, Instant::now() + Duration::from_millis(1500)));
        a.sent = want; // (the other PC's window already is this size)
        ctx.request_repaint();
        return;
    }
    if let Some((target, until)) = a.settling {
        if (inner - target).abs().max_elem() < 2.0 || Instant::now() > until {
            a.settling = None;
            a.sent = picture;
        }
        ctx.request_repaint_after(Duration::from_millis(50));
        return;
    }
    if a.chosen.is_none() || !a.fresh || (picture - a.sent).abs().max_elem() < 2.0 {
        return;
    }
    // Dragging an edge changes the size all the time: one message every 100 ms at most (the other PC waits for it to stop).
    if a.sent_at.is_none_or(|t| t.elapsed() > Duration::from_millis(100)) {
        if let Some(o) = &s.out {
            let _ = o.send(Outgoing::AppSize(picture.x.round() as u32, picture.y.round() as u32));
        }
        a.sent = picture;
        a.sent_at = Some(Instant::now());
    } else {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

/// Opening or closing "Type…" in a window: the picture keeps its size, so the window grows (or
/// shrinks) by the height of the typing panel. Full screen and phones are left alone.
fn grow_for_typing(s: &mut ViewSession, ctx: &egui::Context, mobile: bool) {
    if mobile || s.fullscreen || s.app.is_some() {
        return;
    }
    let h = if s.type_h > 1.0 { s.type_h } else { 46.0 }; // (until it was drawn once, a good guess)
    let size = ctx.content_rect().size();
    let new = if s.typing.is_some() { size + vec2(0.0, h) } else { vec2(size.x, (size.y - h).max(SESSION_MIN_SIZE.y)) };
    if s.saved_size.is_none() {
        s.saved_size = Some(size);
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(SESSION_MIN_SIZE));
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(new));
    s.fit = FIT_TRIES; // then settle on the exact size
}

/// Mouse over the remote picture → the other computer (positions 0..1 over its screen).
/// `visible` is the part of the picture on screen, `rect` the whole (possibly zoomed) picture.
///
/// With touch, a finger only becomes a click when it's lifted without moving (a tap), and a
/// drag once it has moved a little; a second finger turns it into a zoom, so nothing is sent.
fn pointer_to_remote(s: &mut ViewSession, ui: &Ui, area: Rect, visible: Rect, rect: Rect, touch: bool) {
    let events = ui.input(|i| i.events.clone());
    let norm = |p: Pos2| {
        (((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0), ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0))
    };
    let pad_button = |s: &ViewSession| if s.right_next { MouseButton::Right } else { MouseButton::Left };
    if s.pinching {
        s.touch = None;
        if let Some(pad) = s.pad.take()
            && pad.holding
        {
            let b = pad_button(s);
            s.send(InputEvent::Button { button: b, down: false, ctrl: false, shift: false });
        }
        if s.held != 0 {
            // A drag turned into a pinch: let go of the button on the other side.
            for (bit, b) in [(1u8, MouseButton::Left), (2, MouseButton::Right), (4, MouseButton::Middle)] {
                if s.held & bit != 0 {
                    s.send(InputEvent::Button { button: b, down: false, ctrl: false, shift: false });
                }
            }
            s.held = 0;
        }
        return;
    }
    let mut moved: Option<(f32, f32)> = None;
    // Touchpad: holding a finger still for a moment presses the button (then sliding drags).
    if let Some(pad) = &mut s.pad
        && !pad.moved
        && !pad.holding
        && pad.at.elapsed() > Duration::from_millis(450)
    {
        pad.holding = true;
        let b = if s.right_next { MouseButton::Right } else { MouseButton::Left };
        let (x, y) = s.last_pos.unwrap_or((0.5, 0.5));
        s.send(InputEvent::Move { x, y });
        s.send(InputEvent::Button { button: b, down: true, ctrl: false, shift: false });
    }
    for e in events {
        match e {
            Event::PointerMoved(p) if s.pad.is_some() => {
                let pad = s.pad.as_mut().unwrap();
                if !pad.moved && pad.start.distance(p) > 8.0 {
                    pad.moved = true;
                }
                if pad.moved {
                    // Relative move, faster for quick swipes (like a laptop touchpad).
                    let d = p - pad.last;
                    let gain = 1.0 + (d.length() / 10.0).min(2.0);
                    let (x, y) = s.last_pos.unwrap_or((0.5, 0.5));
                    let nx = (x + d.x * gain / rect.width()).clamp(0.0, 1.0);
                    let ny = (y + d.y * gain / rect.height()).clamp(0.0, 1.0);
                    pad.last = p;
                    moved = Some((nx, ny));
                    s.last_pos = Some((nx, ny));
                    s.send(InputEvent::Move { x: nx, y: ny });
                } else {
                    pad.last = p;
                }
            }
            Event::PointerButton { pressed: false, .. } if s.pad.is_some() => {
                let pad = s.pad.take().unwrap();
                let b = pad_button(s);
                let (x, y) = s.last_pos.unwrap_or((0.5, 0.5));
                if pad.holding {
                    s.send(InputEvent::Button { button: b, down: false, ctrl: false, shift: false });
                } else if !pad.moved {
                    // A tap on the touchpad: click where the pointer is.
                    s.send(InputEvent::Move { x, y });
                    s.send(InputEvent::Button { button: b, down: true, ctrl: false, shift: false });
                    s.send(InputEvent::Button { button: b, down: false, ctrl: false, shift: false });
                }
                if b == MouseButton::Right {
                    s.right_next = false;
                }
                s.last_pos = Some((x, y));
            }
            Event::PointerButton { pos, pressed: true, .. } if touch && !visible.contains(pos) && area.contains(pos) => {
                s.touch = None;
                s.pad = Some(Pad { start: pos, last: pos, at: Instant::now(), moved: false, holding: false });
            }
            Event::PointerMoved(p) => {
                if let Some((start, _)) = s.touch
                    && touch
                    && start.distance(p) > 12.0
                {
                    // The finger moved: it's a drag. Press where it started.
                    s.touch = None;
                    let b = if s.right_next { MouseButton::Right } else { MouseButton::Left };
                    let (x, y) = norm(start);
                    s.send(InputEvent::Move { x, y });
                    s.send(InputEvent::Button { button: b, down: true, ctrl: false, shift: false });
                    s.held |= if b == MouseButton::Right { 2 } else { 1 };
                }
                if (visible.contains(p) && !touch) || s.held != 0 {
                    moved = Some(norm(p));
                }
            }
            Event::PointerButton { pos, button, pressed, modifiers } => {
                let mut b = match button {
                    PointerButton::Primary => MouseButton::Left,
                    PointerButton::Secondary => MouseButton::Right,
                    PointerButton::Middle => MouseButton::Middle,
                    PointerButton::Extra1 => MouseButton::Back,
                    PointerButton::Extra2 => MouseButton::Forward,
                };
                if touch && s.right_next && b == MouseButton::Left {
                    b = MouseButton::Right;
                }
                let bit = match b {
                    MouseButton::Left => 1,
                    MouseButton::Right => 2,
                    MouseButton::Middle => 4,
                    MouseButton::Back => 8,
                    MouseButton::Forward => 16,
                };
                if touch && matches!(b, MouseButton::Left | MouseButton::Right) {
                    if pressed {
                        if visible.contains(pos) {
                            s.touch = Some((pos, Instant::now()));
                        }
                        continue;
                    }
                    if s.touch.take().is_some() {
                        // A tap: click where the finger was.
                        let (x, y) = norm(pos);
                        s.send(InputEvent::Move { x, y });
                        s.send(InputEvent::Button { button: b, down: true, ctrl: false, shift: false });
                        s.send(InputEvent::Button { button: b, down: false, ctrl: false, shift: false });
                        s.right_next = false;
                        s.last_pos = Some((x, y));
                        moved = None;
                        continue;
                    }
                }
                if pressed {
                    if !visible.contains(pos) {
                        continue;
                    }
                    s.held |= bit;
                } else {
                    if s.held & bit == 0 {
                        continue;
                    }
                    s.held &= !bit;
                    if touch && b == MouseButton::Right {
                        s.right_next = false;
                    }
                }
                let (x, y) = norm(pos);
                moved = None;
                s.last_pos = Some((x, y));
                s.send(InputEvent::Move { x, y });
                s.send(InputEvent::Button { button: b, down: pressed, ctrl: modifiers.ctrl, shift: modifiers.shift });
            }
            Event::MouseWheel { unit, delta, .. } => {
                if touch || !ui.rect_contains_pointer(visible) {
                    continue;
                }
                let lines = match unit {
                    egui::MouseWheelUnit::Line => delta,
                    egui::MouseWheelUnit::Point => delta / 50.0,
                    egui::MouseWheelUnit::Page => delta * 3.0,
                };
                s.send(InputEvent::Wheel { dy: lines.y, dx: -lines.x });
            }
            _ => {}
        }
    }
    if let Some(p) = moved
        && s.last_pos != Some(p)
    {
        s.last_pos = Some(p);
        s.send(InputEvent::Move { x: p.0, y: p.1 });
    }
}

fn ctrl_key(vk: u16) -> InputEvent {
    InputEvent::Key { vk, ctrl: true, shift: false, alt: false, win: false }
}

/// Windows virtual-key code for a key, and whether the key types a character.
pub(super) fn vk_for(key: Key) -> Option<(u16, bool)> {
    let n = key.name();
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some((c as u16, true));
        }
    }
    if let Some(f) = n.strip_prefix('F')
        && let Ok(i) = f.parse::<u16>()
        && (1..=24).contains(&i)
    {
        return Some((0x6F + i, false));
    }
    Some(match key {
        Key::Backspace => (0x08, false),
        Key::Tab => (0x09, false),
        Key::Enter => (0x0D, false),
        Key::Escape => (0x1B, false),
        Key::Space => (0x20, true),
        Key::PageUp => (0x21, false),
        Key::PageDown => (0x22, false),
        Key::End => (0x23, false),
        Key::Home => (0x24, false),
        Key::ArrowLeft => (0x25, false),
        Key::ArrowUp => (0x26, false),
        Key::ArrowRight => (0x27, false),
        Key::ArrowDown => (0x28, false),
        Key::Insert => (0x2D, false),
        Key::Delete => (0x2E, false),
        Key::Semicolon => (0xBA, true),
        Key::Equals | Key::Plus => (0xBB, true),
        Key::Comma => (0xBC, true),
        Key::Minus => (0xBD, true),
        Key::Period => (0xBE, true),
        Key::Slash => (0xBF, true),
        Key::Backtick => (0xC0, true),
        Key::OpenBracket => (0xDB, true),
        Key::Backslash => (0xDC, true),
        Key::CloseBracket => (0xDD, true),
        Key::Quote => (0xDE, true),
        _ => return None,
    })
}

/// A key press to send, or None when the typed character arrives as text instead.
pub(super) fn key_input(key: Key, m: egui::Modifiers) -> Option<InputEvent> {
    let (vk, types) = vk_for(key)?;
    let altgr = m.ctrl && m.alt;
    if types && (!(m.ctrl || m.alt) || altgr) {
        return None;
    }
    Some(InputEvent::Key { vk, ctrl: m.ctrl, shift: m.shift, alt: m.alt, win: false })
}

// ------------------------------------------------------------------- settings

/// Settings › Remote control.
pub(super) fn remote_settings(ui: &mut Ui, d: &mut SettingsDraft, pal: &Palette, field_w: f32) {
    let small = |t: &str| RichText::new(t.to_string()).size(12.5).color(pal.muted);
    if !cfg!(windows) {
        ui.add(
            egui::Label::new(small(
                "This device can see and control Windows PCs: open a conversation and choose ⋯ › See and control screen. Sharing this device's own screen isn't available.",
            ))
            .wrap(),
        );
        return;
    }
    ui.checkbox(&mut d.remote_allowed, "Let other computers ask to see and control this PC");
    ui.add(egui::Label::new(small("Each request shows a prompt here. Nothing is shared until you click Allow.")).wrap());
    ui.add_space(4.0);
    if d.remote_has_pw && !d.remote_clear_pw {
        ui.label(RichText::new("✔ A master password is set").size(12.5).color(pal.ok));
    } else {
        ui.label(small("No master password: every request must be allowed here."));
    }
    ui.add(egui::Label::new(small("Master password: lets another computer connect without anyone here clicking Allow.")).wrap());
    ui.add(
        egui::TextEdit::singleline(&mut d.remote_pw)
            .password(true)
            .hint_text(if d.remote_has_pw { "Type a new one to change it" } else { "At least 6 characters" })
            .desired_width(field_w)
            .margin(Margin::symmetric(8, 6)),
    );
    if !d.remote_pw.is_empty() {
        ui.add(
            egui::TextEdit::singleline(&mut d.remote_pw2)
                .password(true)
                .hint_text("Repeat the password")
                .desired_width(field_w)
                .margin(Margin::symmetric(8, 6)),
        );
    }
    if d.remote_has_pw {
        ui.checkbox(&mut d.remote_clear_pw, "Remove the master password");
        if d.remote_clear_pw || !d.remote_pw.is_empty() {
            let what = if d.remote_clear_pw { "To remove it" } else { "To change it" };
            ui.label(RichText::new(format!("{what}, type the current master password:")).size(12.5).color(pal.warn));
            ui.add(
                egui::TextEdit::singleline(&mut d.remote_current_pw)
                    .password(true)
                    .hint_text("Current master password")
                    .desired_width(field_w)
                    .margin(Margin::symmetric(8, 6)),
            );
        }
    }
    two_step_settings(ui, d, pal, field_w);
    ui.add_space(6.0);
    ui.checkbox(&mut d.remote_pyrowave, "Use PyroWave (GPU wavelet, for fast wired networks) when the other PC can");
    ui.add(
        egui::Label::new(small(
            "Very fast and sharp, but it needs a good network (about 50–200 Mbit/s while the screen moves) and a graphics card with Vulkan on both PCs. It comes first when both PCs can; the person watching can choose another format.",
        ))
        .wrap(),
    );
    ui.add_space(4.0);
    ui.checkbox(&mut d.remote_video, "Send the screen as video (H.264, using the graphics card) when the other PC can");
    ui.add(
        egui::Label::new(small("Smoother and lighter on the network. If the video doesn't work on either PC, pictures are used instead."))
            .wrap(),
    );
    ui.add_space(6.0);
    ui.checkbox(&mut d.remote_admin_input, "Control administrator windows too");
    ui.add(
        egui::Label::new(small(
            "Windows ignores remote mouse and keyboard in windows opened as administrator (PowerShell, Task Manager…). With this on, Windows asks you once, right away, and from then on they work too every time LAN Command Chat starts, with no more questions.",
        ))
        .wrap(),
    );
    match lancc::admin_input::state() {
        lancc::admin_input::State::On => {
            ui.label(RichText::new("✔ Working: administrator windows can be controlled").size(12.5).color(pal.ok));
        }
        lancc::admin_input::State::Starting => {
            ui.label(small("Waiting for the Windows prompt…"));
        }
        lancc::admin_input::State::Refused if d.remote_admin_input => {
            ui.label(
                RichText::new("Administrator windows aren't ready: Windows has to give permission once (it isn't asked when the program starts).")
                    .size(12.5)
                    .color(pal.warn),
            );
            if ui.button("Turn on again").clicked() {
                lancc::admin_input::enable();
            }
        }
        _ => {}
    }
    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            RichText::new("Anyone who knows the master password can control this PC without asking. Choose a long one and share it only with people you trust.")
                .size(12.0)
                .color(pal.warn),
        )
        .wrap(),
    );
}

/// Setting up an authenticator app: the new secret, its QR code, the code typed to confirm.
pub(super) struct TotpSetup {
    secret: Vec<u8>,
    qr: Option<TextureHandle>,
    code: String,
    error: Option<String>,
}

const ISSUER: &str = "LAN Command Chat";

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A QR code as a picture: black modules on white, with the usual white margin.
fn qr_image(text: &str) -> Option<egui::ColorImage> {
    let (side, dark) = lancc::totp::qr_matrix(text)?;
    let (quiet, scale) = (4usize, 6usize);
    let n = (side + quiet * 2) * scale;
    let mut img = egui::ColorImage::new([n, n], vec![Color32::WHITE; n * n]);
    for y in 0..side {
        for x in 0..side {
            if dark[y * side + x] {
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.pixels[((y + quiet) * scale + dy) * n + (x + quiet) * scale + dx] = Color32::BLACK;
                    }
                }
            }
        }
    }
    Some(img)
}

/// Settings › Remote control › Two-step verification (authenticator app with a QR code).
fn two_step_settings(ui: &mut Ui, d: &mut SettingsDraft, pal: &Palette, field_w: f32) {
    let small = |t: &str| RichText::new(t.to_string()).size(12.5).color(pal.muted);
    ui.add_space(6.0);
    ui.label(RichText::new("Two-step verification").family(bold_family()).size(13.5));
    let account = if d.name.trim().is_empty() { lancc::computer_name() } else { d.name.trim().to_string() };
    let mut start = false;
    if let Some(setup) = &mut d.totp_setup {
        ui.add(egui::Label::new(small("1. In an authenticator app on your phone (Google Authenticator, Microsoft Authenticator, Authy…) add an account and scan this code:")).wrap());
        if setup.qr.is_none()
            && let Some(img) = qr_image(&lancc::totp::otpauth_uri(&setup.secret, &account, ISSUER))
        {
            setup.qr = Some(ui.ctx().load_texture("totp-qr", img, egui::TextureOptions::NEAREST));
        }
        if let Some(t) = &setup.qr {
            ui.add(egui::Image::new((t.id(), vec2(190.0, 190.0))));
        }
        let key = lancc::totp::grouped(&lancc::totp::base32_encode(&setup.secret));
        ui.add(egui::Label::new(small("Can't scan it? Type this key in the app instead (time-based):")).wrap());
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(&key).monospace().size(12.5)).wrap());
            if ui.small_button("Copy").clicked() {
                ui.ctx().copy_text(key.replace(' ', ""));
            }
        });
        ui.add(egui::Label::new(small("2. Type the 6-digit code the app shows now:")).wrap());
        let mut confirm = false;
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut setup.code).hint_text("123 456").char_limit(7).desired_width(110.0).margin(Margin::symmetric(8, 6)));
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                confirm = true;
            }
            if ui.button("Confirm").clicked() {
                confirm = true;
            }
        });
        if let Some(e) = &setup.error {
            ui.add(egui::Label::new(RichText::new(e).size(12.5).color(pal.danger)).wrap());
        }
        let mut cancel = ui.button("Cancel set-up").clicked();
        if confirm {
            if lancc::totp::verify(&setup.secret, &setup.code, unix_now(), None).is_some() {
                d.remote_totp = lancc::totp::base32_encode(&setup.secret);
                cancel = true;
            } else {
                setup.error = Some("That code doesn't match. Type the newest code the app shows, and check that the phone's clock is right.".into());
            }
        }
        if cancel {
            d.totp_setup = None;
        }
    } else if !d.remote_totp.is_empty() {
        ui.label(RichText::new("✔ On: the master password also needs the 6-digit code from your authenticator app").size(12.5).color(pal.ok));
        ui.horizontal(|ui| {
            if ui.button("Turn off").clicked() {
                d.remote_totp.clear();
            }
            if ui.button("New QR code…").on_hover_text("Set up the authenticator app again (the old code stops working)").clicked() {
                start = true;
            }
        });
    } else {
        ui.add(
            egui::Label::new(small(
                "Off. Turn it on so the master password alone isn't enough: whoever connects also needs the 6-digit code shown by an authenticator app on your phone.",
            ))
            .wrap(),
        );
        if ui.button("🔐 Set up with an authenticator app…").clicked() {
            start = true;
        }
    }
    if start {
        d.totp_setup = Some(TotpSetup { secret: lancc::totp::new_secret(), qr: None, code: String::new(), error: None });
    }
    let _ = field_w;
}

/// Check the Remote control part of the settings: (allow requests, stored password hash).
pub(super) fn remote_settings_result(d: &SettingsDraft, current_hash: &str) -> Result<(bool, String), String> {
    let pw = d.remote_pw.as_str();
    // Removing or replacing a master password needs the current one.
    if !current_hash.is_empty() && (d.remote_clear_pw || !pw.is_empty()) {
        if d.remote_current_pw.is_empty() {
            return Err(if d.remote_clear_pw {
                "To remove the master password, type the current one.".into()
            } else {
                "To change the master password, type the current one.".into()
            });
        }
        if !remote::verify_password(&d.remote_current_pw, current_hash) {
            return Err("The current master password isn't right.".into());
        }
    }
    if !pw.is_empty() {
        if pw.chars().count() < MIN_PASSWORD {
            return Err(format!("The master password must have at least {MIN_PASSWORD} characters."));
        }
        if pw != d.remote_pw2 {
            return Err("The two master passwords don't match.".into());
        }
        return Ok((d.remote_allowed, remote::hash_password(pw)));
    }
    if d.remote_clear_pw {
        return Ok((d.remote_allowed, String::new()));
    }
    Ok((d.remote_allowed, current_hash.to_string()))
}

// ----------------------------------------------------------------------- demo

impl App {
    /// Demo screens: `remote` (live view), `remote-ask`, `remote-prompt`, `remote-host`.
    pub(super) fn demo_remote(&mut self, ctx: &egui::Context, what: &str) {
        match what {
            "remote" => self.start_view("demo-build".into(), true, None, None, false),
            // The Type… box: under the picture (window) or floating over it (full screen).
            "remote-type" | "remote-type-full" => {
                self.start_view("demo-build".into(), true, None, None, false);
                if let Some(s) = &mut self.remote.view {
                    s.typing = Some("Hello from the other PC".into());
                    s.fullscreen = what == "remote-type-full";
                }
            }
            "remote-warning" => {
                self.start_view("demo-build".into(), true, None, None, false);
                if let Some(s) = &mut self.remote.view {
                    s.warning = Some(lancc::platform::ADMIN_WINDOW_BLOCKS.into());
                }
            }
            "remote-ask" => self.ask_remote("demo-build".into()),
            "remote-prompt" => {
                self.remote.pending = Some(PendingAsk {
                    peer_id: "demo-laptop".into(),
                    name: "Design Laptop".into(),
                    ip: "192.168.1.57".into(),
                    verified: false,
                    control: true,
                    h264: false,
                    pyro: false,
                    clip: false,
                    app: false,
                    channel: None,
                    at: Instant::now(),
                })
            }
            "remote-host" => self.start_host(ctx, "demo-build".into(), "Build Server".into(), true, false, None, (false, false, false, false)),
            "remote-host-admin" => {
                self.start_host(ctx, "demo-build".into(), "Build Server".into(), true, false, None, (false, false, false, false));
                if let Some(h) = &self.remote.host {
                    h.ctl.admin_in_front.store(true, Ordering::Relaxed);
                }
            }
            "remote-2fa" => {
                if let Some(d) = &mut self.settings_draft {
                    d.totp_setup = Some(TotpSetup { secret: lancc::totp::new_secret(), qr: None, code: String::new(), error: None });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod address_tests {
    use super::super::Peer;
    use lancc::store::PeerRecord;
    use std::net::IpAddr;

    fn peer(ip: &str) -> Peer {
        Peer::new(PeerRecord {
            device_id: "d".into(),
            name: "PC".into(),
            host: "PC".into(),
            ip: ip.into(),
            port: 1,
            key: Vec::new(),
            verified: false,
            first_seen: 0,
            last_seen: 0,
            last_activity: 0,
            os: String::new(),
            mac: String::new(),
        })
    }

    #[test]
    fn the_address_in_use_stays_put_and_the_preferred_one_wins_while_visible() {
        let (a, b): (IpAddr, IpAddr) = ("192.168.1.40".parse().unwrap(), "10.0.0.40".parse().unwrap());
        let mut p = peer("192.168.1.40");
        // Announcements arrive from both cards: no flip-flopping between them.
        p.note_addrs(&[b], a);
        assert_eq!(p.rec.ip, "192.168.1.40");
        assert!(!p.note_addrs(&[a], b), "still the same address");
        assert_eq!(p.rec.ip, "192.168.1.40");
        assert_eq!(p.live_addrs(), vec![a, b], "both listed, the one in use first");
        // The person prefers the second card.
        p.preferred = Some(b);
        assert!(p.note_addrs(&[], a));
        assert_eq!(p.rec.ip, "10.0.0.40");
        assert_eq!(p.live_addrs()[0], b);
        // A preferred address that was never seen isn't used.
        let mut q = peer("192.168.1.40");
        q.preferred = Some("172.16.0.9".parse().unwrap());
        q.note_addrs(&[], a);
        assert_eq!(q.rec.ip, "192.168.1.40");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_windows_codes() {
        let none = egui::Modifiers::NONE;
        let ctrl = egui::Modifiers::CTRL;
        // Plain letters arrive as typed text, not as key presses.
        assert_eq!(key_input(Key::A, none), None);
        assert_eq!(key_input(Key::A, egui::Modifiers::SHIFT), None);
        // Shortcuts and special keys are key presses.
        assert_eq!(key_input(Key::A, ctrl), Some(InputEvent::Key { vk: 0x41, ctrl: true, shift: false, alt: false, win: false }));
        assert_eq!(key_input(Key::Num5, ctrl), Some(InputEvent::Key { vk: 0x35, ctrl: true, shift: false, alt: false, win: false }));
        assert_eq!(key_input(Key::Enter, none), Some(InputEvent::Key { vk: 0x0D, ctrl: false, shift: false, alt: false, win: false }));
        assert_eq!(key_input(Key::F5, none), Some(InputEvent::Key { vk: 0x74, ctrl: false, shift: false, alt: false, win: false }));
        assert_eq!(
            key_input(Key::ArrowLeft, egui::Modifiers::SHIFT),
            Some(InputEvent::Key { vk: 0x25, ctrl: false, shift: true, alt: false, win: false })
        );
        // AltGr (Ctrl+Alt) characters come as text.
        assert_eq!(key_input(Key::OpenBracket, egui::Modifiers { alt: true, ctrl: true, ..Default::default() }), None);
    }

    #[test]
    fn master_password_rules() {
        let mut d = SettingsDraft {
            name: String::new(),
            history_dir: String::new(),
            startup: false,
            port: String::new(),
            theme: ThemeChoice::System,
            notifications: true,
            error: None,
            home_enabled: false,
            home_url: String::new(),
            home_token: String::new(),
            home_language: String::new(),
            home_test_rx: None,
            home_test_result: None,
            remote_allowed: true,
            remote_has_pw: false,
            remote_pw: "abc".into(),
            remote_pw2: "abc".into(),
            remote_clear_pw: false,
            remote_current_pw: String::new(),
            show_usage: true,
            cmd_side: false,
            check_updates: true,
            remote_admin_input: false,
            close_to_tray: true,
            presence_alerts: true,
            remote_video: true,
            remote_pyrowave: true,
            remote_totp: String::new(),
            totp_setup: None,
        };
        assert!(remote_settings_result(&d, "").is_err(), "too short");
        d.remote_pw = "long enough".into();
        assert!(remote_settings_result(&d, "").is_err(), "not repeated");
        d.remote_pw2 = "long enough".into();
        let (_, hash) = remote_settings_result(&d, "").unwrap();
        assert!(remote::verify_password("long enough", &hash));
        d.remote_pw.clear();
        assert_eq!(remote_settings_result(&d, "kept").unwrap().1, "kept");
        // Removing (or changing) a master password needs the current one.
        d.remote_clear_pw = true;
        assert!(remote_settings_result(&d, &hash).is_err(), "current password missing");
        d.remote_current_pw = "wrong one".into();
        assert!(remote_settings_result(&d, &hash).is_err(), "current password wrong");
        d.remote_current_pw = "long enough".into();
        assert_eq!(remote_settings_result(&d, &hash).unwrap().1, "");
        d.remote_clear_pw = false;
        d.remote_pw = "brand new pw".into();
        d.remote_pw2 = "brand new pw".into();
        let (_, newer) = remote_settings_result(&d, &hash).unwrap();
        assert!(remote::verify_password("brand new pw", &newer));
    }
}

#[cfg(test)]
mod app_tests {
    use super::*;

    fn entry(hwnd: u64, pid: u32, exe: &str, title: &str) -> AppEntry {
        AppEntry { item: remote::AppItem { hwnd, pid, title: title.into(), exe: exe.into(), w: 1, h: 1, min: false, icon_len: 0 }, tex: None, icon: None }
    }

    #[test]
    fn an_app_is_found_again_after_a_dropped_connection() {
        let list = vec![entry(1, 10, "a.exe", "A"), entry(2, 20, "b.exe", "B - doc"), entry(3, 30, "b.exe", "B - other")];
        assert_eq!(find_again(&list, &entry(3, 30, "b.exe", "B - renamed").item), Some(2), "the same window");
        assert_eq!(find_again(&list, &entry(9, 99, "b.exe", "B - doc").item), Some(1), "the same program and title in a new window");
        assert_eq!(find_again(&list, &entry(9, 99, "b.exe", "B - gone").item), None);
    }
}
