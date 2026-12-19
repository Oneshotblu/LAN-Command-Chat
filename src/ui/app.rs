//! Application state. The work is split by topic:
//! `net` (network events), `send` (sending and attachments), `actions` (clicks,
//! settings, shortcuts), `view` (main screens) and `modals` (dialogs).

mod actions;
mod chat;
mod cmdeditor;
mod edit;
mod files;
mod homebot;
mod manage;
mod mobile;
mod modals;
mod net;
mod presence;
mod remote;
mod runadmin;
mod send;
mod textmenu;
mod updates;
mod view;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{Id, Margin, Pos2, Rect, Stroke, TextureHandle, Ui};
use image::RgbaImage;
use lancc::crypto::Identity;
use lancc::discovery::{Discovery, DiscoveryEvent, Waker};
use lancc::imaging::Prepared;
use lancc::markdown::{self, Block};
use lancc::netcheck::{FirewallInfo, Fix};
use lancc::protocol::HandshakeHello;
use lancc::store::{MessageRecord, PeerRecord, Settings, Store, ThemeChoice};
use lancc::transport::{Node, NodeEvent, TrustMap};
use lancc::platform;

use super::lru::Lru;
use super::theme::{self, Palette};
use super::widgets::CopiedMap;

/// Command-line options.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Sample data, no network, nothing written to disk.
    pub demo: bool,
    /// Save a picture of the window to this file after ~120 frames, then exit.
    pub screenshot: Option<PathBuf>,
    /// Start minimized (used when launched with Windows).
    pub minimized: bool,
    /// Demo only: open a given screen (settings, netcheck, verify, multi, welcome, search, crop, light).
    pub view: Option<String>,
    /// Phone layout (one screen at a time, large touch targets). Always on for Android.
    pub mobile: bool,
    /// `--mobile-width`: width of the phone preview on the PC.
    pub mobile_width: Option<f32>,
    /// Where settings and history live (Android: the app's private storage).
    pub data_dir: Option<PathBuf>,
}

const ONLINE_FOR: Duration = Duration::from_secs(10);
/// An address counts as "visible now" this long after the device was last seen there.
const ADDR_FRESH: Duration = Duration::from_secs(15);
const CONVERSATION_LIMIT: usize = 400;
/// "Load earlier messages" stops here, whatever the number of clicks.
const LOAD_MORE_LIMIT: usize = 5_000;
/// Chats kept in memory (the open one always is); the others come back from the database.
const CONV_KEEP: usize = 5;
/// The search runs once the typing has stopped for this long.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(250);
/// Most results one search brings back.
const SEARCH_LIMIT: usize = 200;
const THUMB_MAX: u32 = 900;
const FULL_MAX: u32 = 8192;
/// How many textures of each kind are kept (the oldest go; they reload when needed).
const THUMB_CACHE: usize = 64;
const FULL_CACHE: usize = 4;
const TOAST_APP_ID: &str = "LANCommandChat.Desktop";

/// A computer in the list.
#[derive(Clone)]
pub(crate) struct Peer {
    pub rec: PeerRecord,
    pub seen: Option<Instant>,
    pub announced_key: Vec<u8>,
    pub unread: usize,
    pub mismatch: Option<Vec<u8>>,
    pub last_db_write: Instant,
    pub demo_online: bool,
    /// Addresses it was seen at (where its announcements came from, or ones it announced that
    /// are on one of our networks), with when.
    pub addrs: Vec<(IpAddr, Instant)>,
    /// The address the person chose to use (two network cards…); None = automatic.
    pub preferred: Option<IpAddr>,
    /// Its remote control is protected by two-step verification (from its announcement).
    pub two_fa: bool,
    /// It's in Do Not Disturb (from its announcement): its dot is orange.
    pub dnd: bool,
    /// It says in its announcement that it can share one app ("Single app"); older versions don't say.
    pub announces_apps: bool,
    /// It can share one app: learnt from the last remote session with it (None = not known yet); a safety net
    /// beside the announcement.
    pub single_app: Option<bool>,
    /// Online or not, as last told to the person (None = not known yet), and since when the
    /// state differs from that (see `presence`).
    pub told_online: Option<bool>,
    pub presence_change: Option<Instant>,
}

impl Peer {
    pub fn new(rec: PeerRecord) -> Peer {
        Peer {
            rec,
            seen: None,
            announced_key: Vec::new(),
            unread: 0,
            mismatch: None,
            last_db_write: Instant::now(),
            demo_online: false,
            addrs: Vec::new(),
            preferred: None,
            two_fa: false,
            dnd: false,
            announces_apps: false,
            single_app: None,
            told_online: None,
            presence_change: None,
        }
    }
    /// Every address it can be reached at from here right now, the one in use first.
    pub fn live_addrs(&self) -> Vec<IpAddr> {
        let cur: Option<IpAddr> = self.rec.ip.parse().ok();
        let mut v: Vec<IpAddr> = self
            .addrs
            .iter()
            .filter(|(_, t)| self.demo_online || t.elapsed() < ADDR_FRESH)
            .map(|(ip, _)| *ip)
            .collect();
        if let Some(c) = cur
            && !v.contains(&c)
        {
            v.push(c);
        }
        v.sort_by_key(|ip| (Some(*ip) != cur, *ip));
        v
    }

    /// It was just seen at `seen` (`packet` = where the announcement or connection came from):
    /// remember that and pick the address to use: the preferred one while it's visible, otherwise
    /// the one in use while it still works, otherwise `packet`. True = the address in use changed.
    pub fn note_addrs(&mut self, seen: &[IpAddr], packet: IpAddr) -> bool {
        let now = Instant::now();
        for ip in seen.iter().chain(Some(&packet)) {
            match self.addrs.iter_mut().find(|(a, _)| a == ip) {
                Some(e) => e.1 = now,
                None => self.addrs.push((*ip, now)),
            }
        }
        self.addrs.retain(|(_, t)| t.elapsed() < Duration::from_secs(120));
        let fresh = |ip: &IpAddr| self.addrs.iter().any(|(a, t)| a == ip && t.elapsed() < ADDR_FRESH);
        let cur: Option<IpAddr> = self.rec.ip.parse().ok();
        let pick = if let Some(p) = self.preferred.filter(|p| fresh(p)) {
            p
        } else if let Some(c) = cur.filter(|c| fresh(c)) {
            c
        } else {
            packet
        };
        self.rec.ip = pick.to_string();
        cur != Some(pick)
    }

    pub fn online(&self) -> bool {
        self.demo_online || self.seen.is_some_and(|s| s.elapsed() < ONLINE_FOR)
    }

    /// The status dot's colour: green online, orange online in Do Not Disturb, grey offline.
    pub fn dot_color(&self, pal: &theme::Palette) -> egui::Color32 {
        match (self.online(), self.dnd) {
            (true, false) => pal.ok,
            (true, true) => pal.warn,
            (false, _) => pal.muted,
        }
    }

    /// "Online", "Do not disturb" (or nothing when offline).
    pub fn status_word(&self) -> Option<&'static str> {
        match (self.online(), self.dnd) {
            (true, false) => Some("Online"),
            (true, true) => Some("Do not disturb"),
            (false, _) => None,
        }
    }
    pub fn key_for_code(&self) -> &[u8] {
        if !self.rec.key.is_empty() { &self.rec.key } else { &self.announced_key }
    }
    pub fn addr(&self) -> Option<SocketAddr> {
        self.rec.ip.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, self.rec.port))
    }
    pub fn name(&self) -> &str {
        if self.rec.name.trim().is_empty() { &self.rec.host } else { &self.rec.name }
    }
}

/// A message plus its parsed formatting.
pub(crate) struct UiMsg {
    pub rec: MessageRecord,
    pub blocks: Vec<Block>,
}

impl UiMsg {
    pub fn new(rec: MessageRecord) -> UiMsg {
        let blocks = markdown::parse(&rec.text);
        UiMsg { rec, blocks }
    }
}

type PrepResult = Result<(Prepared, egui::ColorImage), String>;

struct Attachment {
    label: String,
    rx: Option<Receiver<PrepResult>>,
    prepared: Option<Prepared>,
    thumb: Option<TextureHandle>,
    error: Option<String>,
    /// A file to send as is (path, name, size) instead of a picture.
    file: Option<(PathBuf, String, u64)>,
}

#[derive(Default)]
struct Composer {
    text: String,
    command_mode: bool,
    attachment: Option<Attachment>,
    reply: Option<(String, String)>,
    /// Id of the sent message being edited (Send then saves the edit).
    editing: Option<String>,
}

struct GroupSend {
    ts: i64,
    snippet: String,
    items: Vec<(String, String)>,
}

struct Net {
    node: Node,
    discovery: Option<Discovery>,
    hello: Arc<Mutex<HandshakeHello>>,
    trust: TrustMap,
    node_tx: Sender<NodeEvent>,
    node_rx: Receiver<NodeEvent>,
    disc_rx: Receiver<DiscoveryEvent>,
    waker: Waker,
    listening: bool,
    listen_error: Option<String>,
    port_in_use: bool,
    discovery_error: Option<String>,
}

struct SettingsDraft {
    name: String,
    history_dir: String,
    startup: bool,
    port: String,
    theme: ThemeChoice,
    notifications: bool,
    error: Option<String>,
    home_enabled: bool,
    home_url: String,
    home_token: String,
    home_language: String,
    /// "Test connection" running / its result.
    home_test_rx: Option<Receiver<Result<String, String>>>,
    home_test_result: Option<Result<String, String>>,
    /// Remote control: accept requests, a master password is set, new password (twice), remove it.
    remote_allowed: bool,
    remote_has_pw: bool,
    remote_pw: String,
    remote_pw2: String,
    remote_clear_pw: bool,
    /// The current master password, needed to remove or change it.
    remote_current_pw: String,
    /// Show the CPU / RAM / GPU bars.
    show_usage: bool,
    /// Command mode in a side panel; look for updates on GitHub.
    cmd_side: bool,
    check_updates: bool,
    /// Remote control also reaches administrator windows (administrator helper).
    remote_admin_input: bool,
    /// ✕ keeps the program in the notification area.
    close_to_tray: bool,
    /// Tell when a device comes online or goes offline.
    presence_alerts: bool,
    /// Remote control: send the screen as H.264 video when the other PC can.
    remote_video: bool,
    /// Remote control: send the screen as PyroWave (GPU wavelet video) when the other PC can.
    remote_pyrowave: bool,
    /// Two-step verification (authenticator app): secret to keep (base32, empty = off), and the
    /// set-up in progress (new secret, its QR code, the code typed to confirm it).
    remote_totp: String,
    totp_setup: Option<remote::TotpSetup>,
}

struct CropState {
    full: RgbaImage,
    tex: TextureHandle,
    drag_start: Option<Pos2>,
    sel: Option<Rect>,
}

struct Viewer {
    file: String,
    actual_size: bool,
}

enum TexState {
    Loading,
    Ready(TextureHandle),
    Failed,
}

struct Textures {
    /// Thumbnails shown in the conversation, and full-size pictures in the viewer.
    thumbs: Lru<TexState>,
    fulls: Lru<TexState>,
    tx: Sender<(String, u32, Result<egui::ColorImage, String>)>,
    rx: Receiver<(String, u32, Result<egui::ColorImage, String>)>,
}

impl Textures {
    /// The cache a texture of this size belongs to.
    fn cache(&mut self, max: u32) -> &mut Lru<TexState> {
        if max > THUMB_MAX { &mut self.fulls } else { &mut self.thumbs }
    }

    fn clear(&mut self) {
        self.thumbs.clear();
        self.fulls.clear();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Info,
    Ok,
    Warn,
}

struct Toast {
    text: String,
    at: Instant,
    kind: ToastKind,
}

/// Everything a click can ask for; applied after drawing.
enum Action {
    SelectPeer(String),
    ToggleMulti,
    ToggleMultiSel(String),
    Copy(String, &'static str),
    CopyImage(String),
    SaveImage(String),
    OpenViewer(String),
    OpenExternal(String),
    Reply(String),
    ReplyWithScreenshot(Option<String>),
    Retry(String),
    StartCapture,
    PasteImage,
    Send { command: bool },
    ClearReply,
    ClearAttachment,
    OpenSettings,
    OpenNetCheck,
    OpenAddPeer,
    Verify(String),
    ClearHistory(String),
    ToggleDnd,
    Fix(Fix),
    OpenSearchResult(String, String),
    LoadMore(String),
    Format(&'static str, &'static str),
    FocusSearchThisConversation,
    /// Pick a picture from the phone's gallery (true = screenshots first).
    #[allow(dead_code)]
    OpenGallery(bool),
    /// Insert the clipboard's text into the message box.
    PasteText,
    /// Back button / back arrow.
    Back,
    /// Ask to remove a computer from the list.
    RemovePeer(String),
    /// Use this address for a device (None = choose automatically).
    PreferIp(String, Option<IpAddr>),
    /// Ask to delete a message for everyone.
    DeleteMessage(String),
    /// Choose any file to send (APK, EXE, ZIP…).
    PickFile,
    /// Open a received/sent file (message id).
    OpenFile(String),
    /// Show a file in Explorer (message id).
    RevealFile(String),
    /// Save a copy of a file somewhere else (message id); on phones: to Downloads.
    SaveFileAs(String),
    /// Edit one of your own sent messages.
    EditMessage(String),
    /// Stop editing without saving.
    CancelEdit,
    /// Send a quick command to the home bot.
    BotSay(String),
    /// Run a received command in the administrator PowerShell: (command, sender device id).
    RunAdmin(String, String),
    /// See (and control) a computer's screen.
    RemoteView(String),
    /// Turn an offline computer on with Wake-on-LAN.
    Wake(String),
    /// Edit the message box (right-click menu, Command-mode line tools).
    ComposerEdit(textmenu::EditOp),
    /// Right-click on a message: open its menu there.
    MessageMenu(String, Pos2),
}

pub struct App {
    opts: Options,
    store: Store,
    settings: Settings,
    identity: Identity,
    my_ip: String,
    net: Option<Net>,
    peers: Vec<Peer>,
    convs: HashMap<String, Vec<UiMsg>>,
    conv_limit: HashMap<String, usize>,
    /// The chats in memory, least recently used first.
    conv_order: VecDeque<String>,
    active: Option<String>,
    multi: bool,
    multi_sel: BTreeSet<String>,
    /// Where each device row was drawn last frame (a file dropped on one goes to that device).
    peer_rows: Vec<(String, Rect)>,
    group_log: Vec<GroupSend>,
    composer: Composer,
    search: String,
    search_this_only: bool,
    search_results: Vec<view::SearchHit>,
    /// Typing that hasn't been searched yet: (when it last changed, text, scope, number).
    search_pending: Option<(Instant, String, Option<String>, u64)>,
    /// Number of the latest search: results of an older one are thrown away.
    search_seq: u64,
    /// The latest search still being read from the history database.
    search_rx: Option<Receiver<(u64, Vec<MessageRecord>)>>,
    /// Colours the result highlights were made with (redone when the theme changes).
    search_pal: Option<Palette>,
    scroll_to: Option<String>,
    highlight: Option<(String, Instant)>,
    textures: RefCell<Textures>,
    copied: RefCell<CopiedMap>,
    toasts: Vec<Toast>,
    settings_draft: Option<SettingsDraft>,
    netcheck_open: bool,
    fw: Option<FirewallInfo>,
    fw_rx: Option<Receiver<FirewallInfo>>,
    fw_started: bool,
    add_peer: Option<(String, Option<String>)>,
    viewer: Option<Viewer>,
    crop: Option<CropState>,
    verify: Option<String>,
    confirm_clear: Option<String>,
    dismissed_banners: HashSet<String>,
    capture_rx: Option<Receiver<Result<(RgbaImage, egui::ColorImage), String>>>,
    send_progress: HashMap<String, (u64, u64)>,
    /// Arriving pictures/files: message id -> (device, received, total, is a file).
    incoming_progress: HashMap<String, (String, u64, u64, bool)>,
    frame: u64,
    screenshot_requested: bool,
    screenshot_done: Arc<AtomicBool>,
    started: Instant,
    last_title: String,
    focus_composer: bool,
    /// A file dropped on a device: send it as soon as its picture is prepared.
    send_after_attach: bool,
    toast_identity_ready: bool,
    /// A clicked desktop notification: the device it was about (None = just open the window).
    toast_click: (Sender<Option<String>>, Receiver<Option<String>>),
    mobile: bool,
    search_open: bool,
    gallery: Option<mobile::Gallery>,
    /// Wi-Fi address and netmask in use (phone app: Wi-Fi only).
    wifi: Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)>,
    wifi_checked: Instant,
    /// This device's networks (address, netmask), refreshed now and then: addresses another
    /// device announces count as visible only when they're on one of them.
    local_nets: (Instant, Vec<(std::net::Ipv4Addr, std::net::Ipv4Addr)>),
    /// The icon in the notification area (PC, not in demo mode).
    tray: Option<lancc::tray::Tray>,
    /// The window is hidden in the notification area.
    in_tray: bool,
    /// "Still running here" was said once.
    tray_hint_shown: bool,
    /// Really quitting (from the tray's Quit, or for an update): the ✕ isn't held back.
    quitting: bool,
    /// Lets the network threads post notifications while the app is in the background.
    notify_gate: Arc<mobile::NotifyGate>,
    /// Removal waiting for confirmation: (device, also delete the conversation).
    confirm_remove: Option<(String, bool)>,
    /// Message waiting for "delete for everyone" confirmation.
    confirm_delete: Option<String>,
    /// Devices removed from the list (ignored by discovery until they write again).
    hidden: HashSet<String>,
    /// Address typed in "Add PC by address": brings a removed PC back.
    unhide_ip: Option<IpAddr>,
    /// Delete notices in flight: notice id -> (device, deleted message id).
    delete_jobs: HashMap<String, (String, String)>,
    /// Edit notices in flight: notice id -> (device, edited message id).
    edit_jobs: HashMap<String, (String, String)>,
    delete_retry: Instant,
    /// Program file waiting for "open it?" confirmation.
    confirm_open: Option<PathBuf>,
    /// Phone file browser (to pick a file to send).
    file_browser: Option<files::FileBrowser>,
    /// Home bot (Home Assistant): replies arriving, conversation context, requests in progress.
    bot_tx: Sender<(String, Result<lancc::homebot::BotReply, lancc::homebot::BotError>)>,
    bot_rx: Receiver<(String, Result<lancc::homebot::BotReply, lancc::homebot::BotError>)>,
    bot_conversation: Option<String>,
    bot_busy: usize,
    egui_ctx: egui::Context,
    /// The administrator PowerShell ("Run as admin"), opened on first use.
    admin_shell: Option<lancc::admin_shell::AdminShell>,
    /// Waiting for confirmation: (command, sender, "don't ask again" ticked).
    confirm_run: Option<(String, String, bool)>,
    /// Senders whose commands may run without asking (until the app closes).
    trusted_run: HashSet<String>,
    /// Remote screen sharing (watching another PC, or this PC being watched).
    remote: remote::RemoteState,
    /// Right edge of the computer list (the search box lines up with the conversation).
    sidebar_right: f32,
    /// Text selected in the messages (for the right-click menu).
    selected_text: Arc<Mutex<String>>,
    /// Open right-click menu on a message.
    msg_menu: Option<textmenu::MsgMenu>,
    /// This PC's CPU / RAM / GPU load (updated every second in the background; PC only).
    usage: Option<Arc<Mutex<lancc::sysinfo::Usage>>>,
    /// Whether the sysinfo thread should measure (window visible and not minimized).
    usage_active: Arc<AtomicBool>,
    /// New versions on GitHub.
    update: updates::UpdateState,
    /// "Get the Android app": QR dialog serving the APK to a phone on the same Wi-Fi.
    apk_dialog: Option<modals::ApkDialog>,
}

fn composer_id() -> Id {
    Id::unique("composer-text")
}

fn search_id() -> Id {
    Id::unique("global-search")
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> App {
        let ctx = &cc.egui_ctx;
        theme::setup_fonts(ctx);
        theme::apply_style(ctx);

        let mobile = opts.mobile || cfg!(target_os = "android");
        if mobile {
            theme::apply_mobile_style(ctx);
        }
        let data_dir = opts.data_dir.clone().unwrap_or_else(lancc::store::default_config_dir);
        let store = if opts.demo {
            Store::in_memory().expect("memory store")
        } else {
            match Store::open(&data_dir) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Couldn't open history ({e}); using a temporary store");
                    Store::in_memory().expect("memory store")
                }
            }
        };
        let identity = store.identity().unwrap_or_else(|_| Identity::generate());
        let mut settings = store.load_settings();
        if !opts.demo && cfg!(windows) {
            settings.launch_at_startup = platform::launch_at_startup_enabled();
        }
        let my_ip = if cfg!(target_os = "android") {
            lancc::discovery::wifi_ipv4().first().map(|(_, ip, _)| ip.to_string()).unwrap_or_else(|| "no Wi-Fi".into())
        } else {
            lancc::discovery::primary_ipv4().map(|i| i.to_string()).unwrap_or_else(|| "no network".into())
        };
        let (tx, rx) = unbounded();
        let (bot_tx, bot_rx) = unbounded();
        let mut app = App {
            opts: opts.clone(),
            store,
            settings,
            identity,
            my_ip,
            net: None,
            peers: Vec::new(),
            convs: HashMap::new(),
            conv_limit: HashMap::new(),
            conv_order: VecDeque::new(),
            active: None,
            multi: false,
            multi_sel: BTreeSet::new(),
            peer_rows: Vec::new(),
            group_log: Vec::new(),
            composer: Composer::default(),
            search: String::new(),
            search_this_only: false,
            search_results: Vec::new(),
            search_pending: None,
            search_seq: 0,
            search_rx: None,
            search_pal: None,
            scroll_to: None,
            highlight: None,
            textures: RefCell::new(Textures {
                thumbs: Lru::new(THUMB_CACHE),
                fulls: Lru::new(FULL_CACHE),
                tx,
                rx,
            }),
            copied: RefCell::new(HashMap::new()),
            toasts: Vec::new(),
            settings_draft: None,
            netcheck_open: false,
            fw: None,
            fw_rx: None,
            fw_started: false,
            add_peer: None,
            viewer: None,
            crop: None,
            verify: None,
            confirm_clear: None,
            dismissed_banners: HashSet::new(),
            capture_rx: None,
            send_progress: HashMap::new(),
            incoming_progress: HashMap::new(),
            frame: 0,
            screenshot_requested: false,
            screenshot_done: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
            last_title: String::new(),
            focus_composer: false,
            send_after_attach: false,
            toast_identity_ready: false,
            toast_click: unbounded(),
            mobile,
            search_open: false,
            gallery: None,
            wifi: None,
            wifi_checked: Instant::now(),
            local_nets: (Instant::now() - Duration::from_secs(3600), Vec::new()),
            tray: None,
            in_tray: false,
            tray_hint_shown: false,
            quitting: false,
            notify_gate: Arc::new(mobile::NotifyGate::default()),
            confirm_remove: None,
            confirm_delete: None,
            hidden: HashSet::new(),
            unhide_ip: None,
            delete_jobs: HashMap::new(),
            edit_jobs: HashMap::new(),
            delete_retry: Instant::now(),
            confirm_open: None,
            file_browser: None,
            bot_tx,
            bot_rx,
            bot_conversation: None,
            bot_busy: 0,
            egui_ctx: ctx.clone(),
            admin_shell: None,
            confirm_run: None,
            trusted_run: HashSet::new(),
            remote: remote::RemoteState::default(),
            sidebar_right: 0.0,
            selected_text: Arc::new(Mutex::new(String::new())),
            msg_menu: None,
            usage: None,
            usage_active: Arc::new(AtomicBool::new(true)),
            update: updates::UpdateState::default(),
            apk_dialog: None,
        };
        ctx.add_plugin(textmenu::SelectionWatcher(app.selected_text.clone()));
        app.apply_theme(ctx);
        if !mobile && app.settings.show_usage {
            app.start_usage();
        }
        // Remote control in administrator windows: through the scheduled task, never a Windows prompt
        // at start-up (without the task the settings show a warning with a button to set it up).
        if cfg!(windows) && !mobile && app.settings.remote_admin_input && !app.opts.demo && app.opts.screenshot.is_none() {
            lancc::admin_input::start_at_launch();
        }
        if app.opts.demo {
            super::demo::populate(&mut app);
            if mobile {
                app.active = None;
            }
            if let Some(v) = app.opts.view.clone() {
                app.demo_view(ctx, &v);
            }
        } else {
            app.hidden = app.store.hidden_peers();
            app.peers = app.store.peers().unwrap_or_default().into_iter().map(Peer::new).collect();
            for p in &mut app.peers {
                p.preferred = app.store.get(&format!("pref_ip:{}", p.rec.device_id)).and_then(|s| s.parse().ok());
            }
            app.sync_bot_peer();
            app.start_net(ctx);
            #[cfg(target_os = "android")]
            mobile::spawn_keep_awake(app.notify_gate.clone());
        }
        // The icon in the notification area (sample data: only for the tray test).
        if cfg!(windows)
            && !mobile
            && app.opts.screenshot.is_none()
            && (!app.opts.demo || std::env::var("LANCC_DEMO_TRAY").is_ok())
        {
            let c = ctx.clone();
            app.tray = Some(lancc::tray::Tray::show(lancc::APP_NAME, move || c.request_repaint()));
        }
        app
    }

    /// Start measuring CPU / RAM / GPU (PC only; stops by itself when `usage` is dropped).
    pub(crate) fn start_usage(&mut self) {
        self.usage = Some(if self.opts.demo {
            // Sample values for the demo pictures.
            Arc::new(Mutex::new(lancc::sysinfo::Usage {
                cpu: Some(23.0),
                ram: Some(61.0),
                gpu: Some(12.0),
                ram_used_mb: 19_900,
                ram_total_mb: 32_600,
            }))
        } else {
            let c = self.egui_ctx.clone();
            let active = self.usage_active.clone();
            lancc::sysinfo::start(Duration::from_secs(1), active, move || c.request_repaint())
        });
    }

    // ------------------------------------------------------------ demo access

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }
    pub(crate) fn identity(&self) -> &Identity {
        &self.identity
    }
    pub(crate) fn peers_mut(&mut self) -> &mut Vec<Peer> {
        &mut self.peers
    }
    pub(crate) fn open_conversation(&mut self, id: &str) {
        self.ensure_conv(id);
        self.open_conv(id);
    }
    pub(crate) fn set_my_ip(&mut self, ip: &str) {
        self.my_ip = ip.to_string();
    }
    pub(crate) fn set_display_name(&mut self, name: &str) {
        self.settings.display_name = name.to_string();
    }
    pub(crate) fn set_composer_text(&mut self, text: &str) {
        self.composer.text = text.to_string();
    }

    // ---------------------------------------------------------------- helpers

    fn apply_theme(&self, ctx: &egui::Context) {
        ctx.set_theme(match self.settings.theme {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
        });
    }

    fn toast(&mut self, text: impl Into<String>, kind: ToastKind) {
        self.toasts.push(Toast { text: text.into(), at: Instant::now(), kind });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn peer(&self, id: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| p.rec.device_id == id)
    }

    /// The window's ✕, Alt+F4 and the icon in the notification area.
    fn window_and_tray(&mut self, ctx: &egui::Context) {
        let (open, quit) = self.tray.as_ref().map(|t| (t.take_open(), t.take_quit())).unwrap_or_default();
        if open {
            self.show_window(ctx);
        }
        // A clicked desktop notification: show the window (also from the tray) and open that chat.
        while let Ok(peer) = self.toast_click.1.try_recv() {
            self.show_window(ctx);
            if let Some(id) = peer.filter(|id| self.peer(id).is_some()) {
                self.apply_one(ctx, Action::SelectPeer(id));
            }
        }
        if quit {
            self.quit_app(ctx);
        }
        // Something needs an answer here (a request to see this screen, a command to run as
        // administrator): show the window.
        if self.in_tray && (self.remote.pending.is_some() || self.confirm_run.is_some()) {
            self.show_window(ctx);
        }
        if self.quitting || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        // Closing while looking at another PC's screen ends that session and goes back to the
        // chat: the program stays open. (An app in a window of its own doesn't take the chat's window.)
        if self.remote_fills_window() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.end_view_on_close(ctx);
            return;
        }
        // The ✕ keeps it running in the notification area; Quit is in the icon's menu.
        if self.tray.is_some() && self.settings.close_to_tray {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(ctx, true);
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context, say_so: bool) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.in_tray = true;
        if say_so
            && !self.tray_hint_shown
            && let Some(t) = &self.tray
        {
            self.tray_hint_shown = true;
            t.balloon(
                "LAN Command Chat is still running",
                "Messages keep arriving here. Click this icon to open it; right-click › Quit to close it.",
            );
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.in_tray = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// Really close the program (the tray's Quit, or before an update).
    pub(super) fn quit_app(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        self.end_all_remote(ctx);
        self.tray = None; // the icon goes away now
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
    }

    fn peer_mut(&mut self, id: &str) -> Option<&mut Peer> {
        self.peers.iter_mut().find(|p| p.rec.device_id == id)
    }

    fn save_peer(&mut self, id: &str) {
        if homebot::is_bot(id) {
            return;
        }
        if let Some(p) = self.peers.iter_mut().find(|p| p.rec.device_id == id) {
            p.last_db_write = Instant::now();
            let _ = self.store.upsert_peer(&p.rec);
        }
    }

    fn ensure_conv(&mut self, peer_id: &str) {
        if !self.convs.contains_key(peer_id) {
            let limit = *self.conv_limit.get(peer_id).unwrap_or(&CONVERSATION_LIMIT);
            let msgs = self.store.conversation(peer_id, limit).unwrap_or_default();
            self.convs.insert(peer_id.to_string(), msgs.into_iter().map(UiMsg::new).collect());
        }
        self.touch_conv(peer_id);
    }

    /// Opens a chat (never the same one again: that would drop what it has loaded).
    fn open_conv(&mut self, peer_id: &str) {
        if self.active.as_deref() != Some(peer_id) {
            self.reset_conv_limit();
        }
        self.active = Some(peer_id.to_string());
    }

    /// The bigger limit is only for the chat being looked at: leaving it brings back the normal
    /// one and gives back the messages loaded beyond it.
    fn reset_conv_limit(&mut self) {
        let Some(id) = self.active.clone() else { return };
        self.conv_limit.insert(id.clone(), CONVERSATION_LIMIT);
        if let Some(c) = self.convs.get_mut(&id)
            && c.len() > CONVERSATION_LIMIT
        {
            let older = c.len() - CONVERSATION_LIMIT;
            c.drain(..older);
        }
    }

    /// Marks the chat as just used and lets go of the oldest ones (never the open chat);
    /// a dropped chat is read from the database again when it is opened.
    fn touch_conv(&mut self, peer_id: &str) {
        self.conv_order.retain(|id| id != peer_id);
        self.conv_order.push_back(peer_id.to_string());
        while self.conv_order.len() > CONV_KEEP {
            let Some(oldest) =
                self.conv_order.iter().find(|id| Some(id.as_str()) != self.active.as_deref()).cloned()
            else {
                break;
            };
            self.conv_order.retain(|id| id != &oldest);
            self.convs.remove(&oldest);
        }
    }

    fn find_msg_mut(&mut self, msg_id: &str) -> Option<&mut UiMsg> {
        self.convs.values_mut().flat_map(|v| v.iter_mut()).find(|m| m.rec.id == msg_id)
    }

    fn window_focused(ctx: &egui::Context) -> bool {
        ctx.input(|i| i.viewport().focused.unwrap_or(true))
    }

    fn unread_total(&self) -> usize {
        self.peers.iter().map(|p| p.unread).sum()
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
        // Runs also while the window is hidden in the notification area.
        self.window_and_tray(ctx);
        // Update sysinfo active flag: measure only when window is visible and not minimized.
        let visible = !self.in_tray && !ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        self.usage_active.store(visible, Ordering::Relaxed);
        if self.opts.screenshot.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.frame += 1;
        if self.frame == 2 && self.opts.minimized {
            // Started with Windows: straight to the notification area (or the taskbar).
            if self.tray.is_some() && self.settings.close_to_tray {
                self.hide_to_tray(&ctx, false);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
        }
        let pal: Palette = *theme::palette(&ctx);
        let mut actions: Vec<Action> = Vec::new();

        // Coming back to an open conversation marks it read.
        if !self.multi
            && Self::window_focused(&ctx)
            && let Some(id) = self.active.clone()
            && let Some(p) = self.peer_mut(&id)
        {
            p.unread = 0;
        }

        self.notify_gate.mark_frame(Self::window_focused(&ctx), self.settings.notifications && !self.settings.do_not_disturb);
        self.notify_gate.set_keep_awake(self.settings.keep_awake_min);

        // Red bar while this PC's screen is shared.
        self.draw_host_bar(ui);
        if self.remote_fills_window() {
            // Looking at another PC's screen: it fills the window, and keys go there.
            self.draw_remote_view(ui, &pal);
        } else {
            self.global_input(&ctx, &mut actions);
            if self.mobile {
                self.draw_mobile(ui, &pal, &mut actions);
            } else {
                self.draw_desktop(ui, &pal, &mut actions);
            }
        }

        self.draw_modals(&ctx, &pal, &mut actions);
        self.draw_toasts(&ctx, &pal);
        // (The remote view draws its own: dropped files go to the PC being watched.)
        if !self.remote_fills_window() {
            self.draw_drop_overlay(&ctx, &pal);
        }
        // One app of another PC, in a window of its own.
        self.draw_app_window(&ctx, &pal);

        self.apply(&ctx, actions);

        if self.focus_composer {
            self.focus_composer = false;
            // On a phone, don't pop the keyboard up by itself.
            if !self.mobile {
                ctx.memory_mut(|m| m.request_focus(composer_id()));
            }
        }
        // Android: egui's own clipboard doesn't reach the phone's, so pass copies on.
        #[cfg(target_os = "android")]
        {
            let copied: Vec<String> = ctx.output(|o| {
                o.commands
                    .iter()
                    .filter_map(|c| if let egui::OutputCommand::CopyText(t) = c { Some(t.clone()) } else { None })
                    .collect()
            });
            if let Some(t) = copied.last() {
                lancc::android::copy_text(t);
            }
        }
        self.handle_screenshot(&ctx);
    }
}

impl App {
    fn draw_desktop(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        let pal = *pal;
        let actions_ref = actions;
        let mut actions = std::mem::take(actions_ref);
        egui::Panel::top("topbar")
            .exact_size(56.0)
            .frame(egui::Frame::new().fill(pal.topbar).inner_margin(Margin::symmetric(14, 0)))
            .show(ui, |ui| self.draw_topbar(ui, &pal, &mut actions));
        let side = egui::Panel::left("devices")
            .resizable(true)
            .default_size(300.0)
            .size_range(250.0..=440.0)
            .frame(egui::Frame::new().fill(pal.panel))
            .show(ui, |ui| self.draw_sidebar(ui, &pal, &mut actions));
        self.sidebar_right = side.response.rect.right();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg)).show(ui, |ui| {
            let r = ui.max_rect();
            ui.painter().vline(r.left(), r.y_range(), Stroke::new(1.0, pal.border));
            ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, pal.border));
            if !self.search.trim().is_empty() {
                self.draw_search(ui, &pal, &mut actions);
            } else if self.multi {
                self.draw_multi(ui, &pal, &mut actions);
            } else if let Some(id) = self.active.clone() {
                self.draw_conversation(ui, &pal, &id, &mut actions);
            } else {
                self.draw_welcome(ui, &pal, &mut actions);
            }
        });
        *actions_ref = actions;
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.remote.shutdown();
        if let Some(net) = &self.net {
            if let Some(d) = &net.discovery {
                d.stop();
            }
            net.node.stop();
        }
        if !self.opts.demo {
            for p in &self.peers {
                if homebot::is_bot(&p.rec.device_id) {
                    continue;
                }
                let _ = self.store.upsert_peer(&p.rec);
            }
        }
    }
}
