//! Applying clicks, saving settings, network fixes, shortcuts and the --screenshot option.

use std::sync::atomic::Ordering;

use super::*;
use egui::{Key, KeyboardShortcut, Modifiers};
#[allow(unused_imports)]
use lancc::imaging;
use lancc::netcheck;
use lancc::protocol::MsgKind;
use lancc::DISCOVERY_PORT;

impl App {
    pub(super) fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        for a in actions {
            self.apply_one(ctx, a);
        }
    }

    pub(super) fn apply_one(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::SelectPeer(id) => {
                self.cancel_edit();
                self.ensure_conv(&id);
                if let Some(p) = self.peer_mut(&id) {
                    p.unread = 0;
                }
                self.open_conv(&id);
                self.search.clear();
                self.search_results.clear();
                self.focus_composer = true;
            }
            Action::ToggleMulti => {
                self.multi = !self.multi;
                if self.multi {
                    self.multi_sel.clear();
                    if let Some(a) = &self.active
                        && !super::homebot::is_bot(a)
                    {
                        self.multi_sel.insert(a.clone());
                    }
                }
                self.composer.reply = None;
            }
            Action::ToggleMultiSel(id) => {
                if super::homebot::is_bot(&id) {
                    self.toast("The home bot can't receive messages sent to several computers.", ToastKind::Info);
                } else if !self.multi_sel.remove(&id) {
                    self.multi_sel.insert(id);
                }
            }
            Action::BotSay(text) => self.send_to_bot(&text),
            Action::RunAdmin(cmd, peer) => self.request_run_admin(cmd, peer),
            Action::RemoteView(peer) => self.ask_remote(peer),
            Action::Wake(id) => {
                let mac = self.peer(&id).and_then(|p| lancc::wol::parse_mac(&p.rec.mac));
                let ip = self.peer(&id).and_then(|p| p.rec.ip.parse().ok());
                match mac {
                    Some(mac) if lancc::wol::wake(mac, ip) > 0 => self.toast("Wake signal sent", ToastKind::Ok),
                    _ => self.toast("Couldn't send the wake signal", ToastKind::Warn),
                }
            }
            Action::PreferIp(id, ip) => self.prefer_ip(&id, ip),
            Action::ComposerEdit(op) => self.composer_op(ctx, op),
            Action::MessageMenu(id, pos) => self.open_message_menu(ctx, id, pos),
            Action::Copy(text, what) => {
                ctx.copy_text(text);
                self.toast(format!("{what} copied"), ToastKind::Ok);
            }
            #[cfg(target_os = "android")]
            Action::CopyImage(_) => self.toast("On the phone, use Save to keep the picture in your Gallery.", ToastKind::Info),
            #[cfg(not(target_os = "android"))]
            Action::CopyImage(file) => match self.store.read_image(&file).and_then(|b| imaging::decode(&b).ok()) {
                Some(img) => {
                    let ok = arboard::Clipboard::new()
                        .and_then(|mut c| {
                            c.set_image(arboard::ImageData {
                                width: img.width() as usize,
                                height: img.height() as usize,
                                bytes: std::borrow::Cow::Owned(img.into_raw()),
                            })
                        })
                        .is_ok();
                    if ok {
                        self.toast("Image copied", ToastKind::Ok);
                    } else {
                        self.toast("Couldn't copy the image", ToastKind::Warn);
                    }
                }
                None => self.toast("Image not found in history", ToastKind::Warn),
            },
            #[cfg(target_os = "android")]
            Action::SaveImage(file) => {
                let ext = if file.ends_with(".jpg") { "jpg" } else { "png" };
                let name = format!("screenshot-{}.{ext}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                let dir = std::path::Path::new(&lancc::android::external_storage()).join("Pictures").join(lancc::APP_NAME);
                let res = self
                    .store
                    .read_image(&file)
                    .ok_or_else(|| "image not found".to_string())
                    .and_then(|b| {
                        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                        let p = dir.join(&name);
                        std::fs::write(&p, b).map_err(|e| e.to_string())?;
                        Ok(p)
                    });
                match res {
                    Ok(p) => {
                        lancc::android::media_scan(&p.to_string_lossy());
                        self.toast(format!("Saved to Gallery › Pictures › {}", lancc::APP_NAME), ToastKind::Ok);
                    }
                    Err(e) => self.toast(format!("Couldn't save: {e}"), ToastKind::Warn),
                }
            }
            #[cfg(not(target_os = "android"))]
            Action::SaveImage(file) => {
                let ext = if file.ends_with(".jpg") { "jpg" } else { "png" };
                let name = format!("screenshot-{}.{ext}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                if let Some(bytes) = self.store.read_image(&file)
                    && let Some(path) = rfd::FileDialog::new()
                        .set_file_name(&name)
                        .add_filter(if ext == "jpg" { "JPEG image" } else { "PNG image" }, &[ext])
                        .save_file()
                {
                    match std::fs::write(&path, bytes) {
                        Ok(()) => self.toast(format!("Saved to {}", path.display()), ToastKind::Ok),
                        Err(e) => self.toast(format!("Couldn't save: {e}"), ToastKind::Warn),
                    }
                }
            }
            Action::OpenViewer(file) => self.viewer = Some(Viewer { file, actual_size: false }),
            Action::OpenExternal(file) => match self.store.image_path(&file) {
                Some(p) => platform::shell_open(&p.to_string_lossy()),
                None => self.toast("Not available in demo mode", ToastKind::Info),
            },
            Action::Reply(id) => {
                if let Some(m) = self.find_msg_mut(&id) {
                    let snip = if m.rec.kind == MsgKind::File {
                        super::files::file_snippet(&m.rec)
                    } else if m.rec.kind == MsgKind::Image && m.rec.text.trim().is_empty() {
                        "📷 Screenshot".to_string()
                    } else {
                        markdown::snippet(&m.rec.text, 80)
                    };
                    self.composer.reply = Some((id, snip));
                    self.focus_composer = true;
                }
            }
            Action::ReplyWithScreenshot(id) => {
                if let Some(id) = id {
                    self.apply_one(ctx, Action::Reply(id));
                }
                self.start_capture(ctx);
            }
            Action::Retry(id) => self.retry(&id),
            Action::StartCapture => self.start_capture(ctx),
            Action::OpenGallery(screenshots) => self.open_gallery(screenshots),
            Action::PasteText => match super::mobile::clipboard_text() {
                Some(t) => {
                    if !self.composer.text.is_empty() && !self.composer.text.ends_with('\n') {
                        self.composer.text.push('\n');
                    }
                    self.composer.text.push_str(&t);
                    self.focus_composer = true;
                }
                None => self.toast("The clipboard is empty.", ToastKind::Info),
            },
            Action::Back => self.go_back(),
            Action::RemovePeer(id) if super::homebot::is_bot(&id) => {
                self.settings.home_enabled = false;
                let _ = self.store.save_settings(&self.settings);
                self.sync_bot_peer();
                self.toast("Home bot turned off. Turn it on again in Settings › Home bot.", ToastKind::Info);
            }
            Action::RemovePeer(id) => self.confirm_remove = Some((id, false)),
            Action::DeleteMessage(id) => self.confirm_delete = Some(id),
            Action::EditMessage(id) => self.start_edit(ctx, &id),
            Action::CancelEdit => self.cancel_edit(),
            a @ (Action::OpenFile(_) | Action::RevealFile(_) | Action::SaveFileAs(_)) => self.file_action(a),
            Action::PickFile => {
                if cfg!(target_os = "android") || (self.mobile && self.opts.demo) {
                    self.open_file_browser();
                } else {
                    #[cfg(not(target_os = "android"))]
                    if let Some(path) = rfd::FileDialog::new().set_title("Choose a file to send").pick_file() {
                        // Pictures still get a preview; anything else is sent as is.
                        self.attach_path(path);
                    }
                }
            }
            #[cfg(target_os = "android")]
            Action::PasteImage => self.open_gallery(true),
            #[cfg(not(target_os = "android"))]
            Action::PasteImage => {
                let img = arboard::Clipboard::new().and_then(|mut c| c.get_image()).ok();
                match img {
                    Some(d) => match RgbaImage::from_raw(d.width as u32, d.height as u32, d.bytes.into_owned()) {
                        Some(img) => self.attach_rgba(img, "Pasted image"),
                        None => self.toast("The clipboard image couldn't be read", ToastKind::Warn),
                    },
                    None => self.toast(
                        "There's no image on the clipboard. Copy a screenshot first (Win+Shift+S).",
                        ToastKind::Info,
                    ),
                }
            }
            Action::Send { command } => self.send_current(command),
            Action::ClearReply => self.composer.reply = None,
            Action::ClearAttachment => self.composer.attachment = None,
            Action::OpenSettings => {
                self.settings_draft = Some(SettingsDraft {
                    name: self.settings.display_name.clone(),
                    history_dir: self
                        .store
                        .history_dir()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| self.settings.history_dir.display().to_string()),
                    startup: self.settings.launch_at_startup,
                    port: self.settings.port.to_string(),
                    theme: self.settings.theme,
                    notifications: self.settings.notifications,
                    error: None,
                    home_enabled: self.settings.home_enabled,
                    home_url: self.settings.home_url.clone(),
                    home_token: self.settings.home_token.clone(),
                    home_language: self.settings.home_language.clone(),
                    home_test_rx: None,
                    home_test_result: None,
                    remote_allowed: self.settings.remote_allowed,
                    remote_has_pw: !self.settings.remote_password.is_empty(),
                    remote_pw: String::new(),
                    remote_pw2: String::new(),
                    remote_clear_pw: false,
                    remote_current_pw: String::new(),
                    show_usage: self.settings.show_usage,
                    cmd_side: self.settings.cmd_side,
                    check_updates: self.settings.check_updates,
                    remote_admin_input: self.settings.remote_admin_input,
                    close_to_tray: self.settings.close_to_tray,
                    presence_alerts: self.settings.presence_alerts,
                    remote_video: self.settings.remote_video,
                    remote_pyrowave: self.settings.remote_pyrowave,
                    remote_totp: self.settings.remote_totp.clone(),
                    totp_setup: None,
                })
            }
            Action::OpenNetCheck => {
                self.netcheck_open = true;
                self.start_firewall_query();
            }
            Action::OpenAddPeer => self.add_peer = Some((String::new(), None)),
            Action::Verify(id) => self.verify = Some(id),
            Action::ClearHistory(id) => self.confirm_clear = Some(id),
            Action::ToggleDnd => {
                self.settings.do_not_disturb = !self.settings.do_not_disturb;
                let _ = self.store.save_settings(&self.settings);
                // Others see it at once (their dot for this device turns orange / green).
                let dnd = self.settings.do_not_disturb;
                if let Some(d) = self.net.as_ref().and_then(|n| n.discovery.as_ref()) {
                    d.update(|a| a.dnd = dnd);
                }
                if self.settings.do_not_disturb {
                    self.toast("Do Not Disturb is on — notifications are paused", ToastKind::Info);
                } else {
                    self.toast("Do Not Disturb is off", ToastKind::Info);
                }
            }
            Action::Fix(f) => self.run_fix(ctx, f),
            Action::OpenSearchResult(peer, msg) => {
                self.multi = false;
                self.ensure_conv(&peer);
                let present = self.convs.get(&peer).is_some_and(|c| c.iter().any(|m| m.rec.id == msg));
                if !present {
                    // Load just far enough back to reach the message (+ 50), not the whole chat.
                    let need = self.store.messages_newer_than(&peer, &msg).map_or(CONVERSATION_LIMIT, |n| n + 51);
                    self.conv_limit.insert(peer.clone(), need.max(CONVERSATION_LIMIT));
                    self.convs.remove(&peer);
                    self.ensure_conv(&peer);
                }
                if let Some(p) = self.peer_mut(&peer) {
                    p.unread = 0;
                }
                self.open_conv(&peer);
                self.scroll_to = Some(msg.clone());
                self.highlight = Some((msg, Instant::now()));
                self.search.clear();
                self.search_results.clear();
            }
            Action::LoadMore(peer) => {
                let cur = *self.conv_limit.get(&peer).unwrap_or(&CONVERSATION_LIMIT);
                if cur < LOAD_MORE_LIMIT {
                    self.conv_limit.insert(peer.clone(), (cur + CONVERSATION_LIMIT).min(LOAD_MORE_LIMIT));
                    self.convs.remove(&peer);
                    self.ensure_conv(&peer);
                }
            }
            Action::Format(before, after) => self.wrap_selection(ctx, before, after),
            Action::FocusSearchThisConversation => {
                self.search_this_only = true;
                ctx.memory_mut(|m| m.request_focus(search_id()));
            }
        }
    }

    /// Wrap the selected composer text in formatting markers (or insert them at the cursor).
    fn wrap_selection(&mut self, ctx: &egui::Context, before: &str, after: &str) {
        let id = composer_id();
        let text = &mut self.composer.text;
        let state = egui::TextEdit::load_state(ctx, id);
        let char_len = text.chars().count();
        let (a, b) = state
            .as_ref()
            .and_then(|s| s.cursor.char_range())
            .map(|r| {
                let [x, y] = r.sorted_cursors();
                (x.index.0.min(char_len), y.index.0.min(char_len))
            })
            .unwrap_or((char_len, char_len));
        let byte = |ci: usize| text.char_indices().nth(ci).map(|(i, _)| i).unwrap_or(text.len());
        let (ba, bb) = (byte(a), byte(b));
        let selected = text[ba..bb].to_string();
        let mut insert = String::new();
        let line_start = before.ends_with('\n') || before == "- " || before == "1. ";
        if line_start && ba > 0 && !text[..ba].ends_with('\n') {
            insert.push('\n');
        }
        insert.push_str(before);
        insert.push_str(&selected);
        insert.push_str(after);
        text.replace_range(ba..bb, &insert);
        let cursor_chars = a + insert.chars().count() - after.chars().count();
        if let Some(mut s) = state {
            let c = egui::text::CCursor::new(cursor_chars);
            s.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
            s.store(ctx, id);
        }
        self.focus_composer = true;
    }

    fn run_fix(&mut self, ctx: &egui::Context, f: Fix) {
        match f {
            Fix::AllowInFirewall => {
                if self.opts.demo {
                    self.toast("Not available in demo mode", ToastKind::Info);
                    return;
                }
                let (prog, args) = netcheck::allow_firewall_command(&platform::current_exe());
                match platform::run_elevated(&prog, &args) {
                    Ok(()) => {
                        self.toast("Firewall permission added. Checking again…", ToastKind::Ok);
                        self.fw = None;
                        let (tx, rx) = unbounded();
                        let exe = platform::current_exe();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_secs(3));
                            let _ = tx.send(netcheck::query_firewall(&exe));
                        });
                        self.fw_rx = Some(rx);
                    }
                    Err(_) => self.toast(
                        "Windows didn't give permission. Click the button again and choose \"Yes\".",
                        ToastKind::Warn,
                    ),
                }
            }
            #[cfg(target_os = "android")]
            Fix::OpenNetworkSettings => {
                lancc::android::open_wifi_settings();
            }
            #[cfg(not(target_os = "android"))]
            Fix::OpenNetworkSettings => platform::shell_open("ms-settings:network-status"),
            Fix::ChangePort => {
                self.netcheck_open = false;
                self.apply_one(ctx, Action::OpenSettings);
            }
            Fix::SearchAgain => {
                if let Some(d) = self.net.as_ref().and_then(|n| n.discovery.as_ref()) {
                    d.announce_now();
                }
                self.toast("Searching the network…", ToastKind::Info);
            }
            Fix::AddByAddress => {
                self.netcheck_open = false;
                self.add_peer = Some((String::new(), None));
            }
        }
    }

    pub(super) fn save_settings_draft(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.settings_draft else { return };
        let name = d.name.trim().to_string();
        if name.is_empty() || name.chars().count() > 40 {
            d.error = Some("Display name must be 1–40 characters.".into());
            return;
        }
        let port: u16 = match d.port.trim().parse() {
            Ok(p) if p >= 1024 => p,
            _ => {
                d.error = Some("Port must be a number between 1024 and 65535.".into());
                return;
            }
        };
        if port == DISCOVERY_PORT {
            d.error = Some(format!("Port {DISCOVERY_PORT} is used for finding other PCs. Choose another one."));
            return;
        }
        let history = PathBuf::from(d.history_dir.trim());
        let (startup, theme, notifications) = (d.startup, d.theme, d.notifications);
        let home = (d.home_enabled, d.home_url.trim().to_string(), d.home_token.trim().to_string(), d.home_language.trim().to_string());
        if home.0 && home.1.is_empty() {
            d.error = Some("To use the home bot, enter your Home Assistant address (for example http://192.168.1.10:8123).".into());
            return;
        }
        if home.0
            && let Err(e) = lancc::homebot::parse_url(&home.1)
        {
            d.error = Some(e.friendly());
            return;
        }
        if d.totp_setup.is_some() {
            d.error = Some("Finish setting up the authenticator app (type the code it shows and click Confirm), or click Cancel set-up.".into());
            return;
        }
        let remote_totp = d.remote_totp.clone();
        let (remote_allowed, remote_password) = match super::remote::remote_settings_result(d, &self.settings.remote_password) {
            Ok(r) => r,
            Err(e) => {
                d.error = Some(e);
                return;
            }
        };

        if !self.opts.demo && !history.as_os_str().is_empty() && self.store.history_dir() != Some(history.as_path()) {
            if let Err(e) = self.store.move_history(&history) {
                if let Some(d) = &mut self.settings_draft {
                    d.error = Some(format!("Couldn't use that history folder: {e}"));
                }
                return;
            }
            self.convs.clear();
            self.conv_order.clear();
            self.textures.borrow_mut().clear();
            if let Some(net) = &self.net {
                net.node.set_incoming_dir(self.store.incoming_dir());
            }
        }
        if !self.opts.demo
            && startup != self.settings.launch_at_startup
            && let Err(e) = platform::set_launch_at_startup(startup, &platform::current_exe())
        {
            if let Some(d) = &mut self.settings_draft {
                d.error = Some(format!("Couldn't change the startup setting: {e}"));
            }
            return;
        }
        let name_changed = name != self.settings.display_name;
        let port_changed = port != self.settings.port;
        self.settings.display_name = name.clone();
        self.settings.port = port;
        if !history.as_os_str().is_empty() {
            self.settings.history_dir = history;
        }
        self.settings.launch_at_startup = startup;
        self.settings.theme = theme;
        self.settings.notifications = notifications;
        let bot_changed = (self.settings.home_enabled, &self.settings.home_url, &self.settings.home_token)
            != (home.0, &home.1, &home.2);
        (self.settings.home_enabled, self.settings.home_url, self.settings.home_token, self.settings.home_language) = home;
        if bot_changed {
            self.bot_conversation = None;
        }
        self.settings.remote_allowed = remote_allowed;
        self.settings.remote_password = remote_password;
        if let Some(d) = &self.settings_draft {
            self.settings.cmd_side = d.cmd_side;
            self.settings.check_updates = d.check_updates;
            self.settings.close_to_tray = d.close_to_tray;
            self.settings.presence_alerts = d.presence_alerts;
            self.settings.remote_video = d.remote_video;
            self.settings.remote_pyrowave = d.remote_pyrowave;
            let was = self.settings.remote_admin_input;
            self.settings.remote_admin_input = d.remote_admin_input;
            if !self.opts.demo && cfg!(windows) {
                use lancc::admin_input::State;
                if d.remote_admin_input && matches!(lancc::admin_input::state(), State::Off | State::Refused) {
                    lancc::admin_input::enable(); // Windows asks once, only if the task isn't there yet
                } else if !d.remote_admin_input && was {
                    lancc::admin_input::disable(); // removes the task (Windows asks once)
                }
            }
        }
        let show_usage = self.settings_draft.as_ref().is_some_and(|d| d.show_usage);
        if show_usage != self.settings.show_usage {
            self.settings.show_usage = show_usage;
            if show_usage && !self.mobile {
                self.start_usage();
            } else {
                self.usage = None; // the measuring thread stops by itself
            }
        }
        self.settings.remote_totp = remote_totp;
        self.sync_bot_peer();
        let _ = self.store.save_settings(&self.settings);
        self.apply_theme(ctx);
        if name_changed && let Some(net) = &self.net {
            net.hello.lock().unwrap().name = name.clone();
            if let Some(d) = &net.discovery {
                d.update(|a| a.name = name.clone());
            }
        }
        // Tell the others whether this PC's remote control needs an authenticator code.
        let two_fa = self.announces_two_fa();
        if let Some(d) = self.net.as_ref().and_then(|n| n.discovery.as_ref()) {
            let dnd = self.settings.do_not_disturb;
            d.update(|a| {
                a.two_fa = two_fa;
                a.dnd = dnd;
            });
        }
        if port_changed {
            self.restart_listener();
        }
        self.settings_draft = None;
        self.toast("Settings saved", ToastKind::Ok);
    }

    pub(super) fn run_search(&mut self) {
        // A new text makes any search already running outdated; the query itself waits for the
        // typing to stop (see `pump_search`).
        self.search_seq += 1;
        if self.search.trim().is_empty() {
            self.search_pending = None;
            self.search_results.clear();
            return;
        }
        let scope = if self.search_this_only { self.active.clone() } else { None };
        self.search_pending = Some((Instant::now(), self.search.clone(), scope, self.search_seq));
    }

    /// Starting the search 250 ms after the last key, off the UI thread; results that arrive
    /// when a newer search has started are dropped.
    pub(super) fn pump_search(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.search_rx.take() {
            match rx.try_recv() {
                Ok((seq, rows)) => {
                    if seq == self.search_seq && !self.search.trim().is_empty() {
                        let q = self.search.trim().to_string();
                        self.set_search_hits(rows, &q, theme::palette(ctx));
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => self.search_rx = Some(rx),
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
        }
        let Some((at, query, scope, seq)) = self.search_pending.clone() else { return };
        if seq != self.search_seq || query != self.search || query.trim().is_empty() {
            self.search_pending = None;
            return;
        }
        let left = SEARCH_DEBOUNCE.saturating_sub(at.elapsed());
        if !left.is_zero() {
            ctx.request_repaint_after(left);
            return;
        }
        self.search_pending = None;
        self.start_search(ctx, query, scope, seq);
    }

    /// Reads the history on a second, read-only connection in a background thread.
    fn start_search(&mut self, ctx: &egui::Context, query: String, scope: Option<String>, seq: u64) {
        let Some(path) = self.store.history_file() else {
            // Demo and tests: everything is in memory, nothing to move off this thread.
            let rows = self.store.search(&query, scope.as_deref(), SEARCH_LIMIT).unwrap_or_default();
            self.set_search_hits(rows, query.trim(), theme::palette(ctx));
            return;
        };
        let (tx, rx) = unbounded();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let rows = Store::search_readonly(&path, &query, scope.as_deref(), SEARCH_LIMIT).unwrap_or_default();
            if tx.send((seq, rows)).is_ok() {
                ctx.request_repaint();
            }
        });
        self.search_rx = Some(rx);
    }

    pub(super) fn any_modal(&self) -> bool {
        self.update.confirm
            || self.remote.ask.is_some()
            || self.remote.pending.is_some()
            || self.settings_draft.is_some()
            || self.netcheck_open
            || self.add_peer.is_some()
            || self.viewer.is_some()
            || self.crop.is_some()
            || self.verify.is_some()
            || self.confirm_clear.is_some()
            || self.gallery.is_some()
            || self.confirm_remove.is_some()
            || self.confirm_delete.is_some()
            || self.confirm_open.is_some()
            || self.file_browser.is_some()
            || self.confirm_run.is_some()
            || self.apk_dialog.is_some()
    }

    /// Back button: close what's open, step back to the list, or (Android) leave the app running in the background.
    fn go_back(&mut self) {
        if self.remote.ask.is_some() {
            self.remote.ask = None;
        } else if self.viewer.is_some() {
            self.viewer = None;
        } else if self.gallery.is_some() {
            self.gallery = None;
        } else if self.file_browser.is_some() {
            self.file_browser = None;
        } else if self.apk_dialog.is_some() {
            self.apk_dialog = None;
        } else if self.confirm_open.is_some() {
            self.confirm_open = None;
        } else if self.confirm_run.is_some() {
            self.confirm_run = None;
        } else if self.crop.is_some() {
            self.crop = None;
        } else if self.settings_draft.is_some() {
            self.settings_draft = None;
        } else if self.netcheck_open {
            self.netcheck_open = false;
        } else if self.add_peer.is_some()
            || self.verify.is_some()
            || self.confirm_clear.is_some()
            || self.confirm_remove.is_some()
            || self.confirm_delete.is_some()
        {
            self.add_peer = None;
            self.verify = None;
            self.confirm_clear = None;
            self.confirm_remove = None;
            self.confirm_delete = None;
        } else if self.composer.editing.is_some() {
            self.cancel_edit();
        } else if !self.search.is_empty() || self.search_open {
            self.search.clear();
            self.search_results.clear();
            self.search_open = false;
        } else if self.multi {
            self.multi = false;
        } else if self.mobile && self.active.is_some() {
            self.reset_conv_limit();
            self.active = None;
        } else {
            #[cfg(target_os = "android")]
            lancc::android::move_to_back();
        }
    }

    /// The device row under the mouse while a file is dragged over the list or dropped on it
    /// (Windows only; not while sending to several devices or with a dialog open). The pointer
    /// egui knows is out of date during a drag from Explorer, so the real cursor is read first.
    pub(super) fn drop_row(&self, ctx: &egui::Context) -> Option<(String, Rect)> {
        if !cfg!(windows) || self.mobile || self.multi || self.any_modal() {
            return None;
        }
        let ppp = ctx.pixels_per_point();
        let pos = match platform::cursor_in_window() {
            Some((x, y)) => Pos2::new(x as f32 / ppp, y as f32 / ppp),
            None => ctx.input(|i| i.pointer.latest_pos())?,
        };
        view::row_at(&self.peer_rows, pos).cloned()
    }

    pub(super) fn global_input(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let can_attach = (self.active.is_some() || self.multi) && !self.any_modal();
        // Image pasted (Ctrl+V with an image on the clipboard)
        let pasted: Vec<Arc<egui::ColorImage>> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| if let egui::Event::PasteImage(img) = e { Some(img.clone()) } else { None })
                .collect()
        });
        if let Some(img) = pasted.into_iter().next_back() {
            if can_attach {
                let mut buf = Vec::with_capacity(img.pixels.len() * 4);
                for p in &img.pixels {
                    buf.extend_from_slice(&p.to_srgba_unmultiplied());
                }
                if let Some(rgba) = RgbaImage::from_raw(img.size[0] as u32, img.size[1] as u32, buf) {
                    self.attach_rgba(rgba, "Pasted image");
                }
            } else {
                self.toast("Open a conversation first, then paste the image.", ToastKind::Info);
            }
        }
        // Files dropped on the window
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if let Some(path) = dropped.into_iter().next() {
            if let Some((id, _)) = self.drop_row(ctx) {
                // Dropped on a device in the list: open that chat and send the file straight away.
                self.apply_one(ctx, Action::SelectPeer(id));
                self.attach_path(path);
                self.send_attachment_now();
            } else if can_attach {
                // Pictures become screenshots; anything else (APK, EXE, ZIP…) is sent as a file.
                self.attach_path(path);
            } else {
                self.toast("Open a conversation first, then drop the file.", ToastKind::Info);
            }
        }
        // Shortcuts
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::F))) {
            ctx.memory_mut(|m| m.request_focus(search_id()));
        }
        if can_attach
            && ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::S)))
        {
            actions.push(Action::StartCapture);
        }
        // Android Back button (and the mouse "back" button on desktop).
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::BrowserBack)) {
            actions.push(Action::Back);
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.msg_menu.is_some() {
                self.msg_menu = None;
            } else if self.viewer.is_some() {
                self.viewer = None;
            } else if self.composer.editing.is_some() && !self.any_modal() {
                self.cancel_edit();
            } else if self.crop.is_some() {
                self.crop = None;
            } else if !self.search.is_empty() {
                self.search.clear();
                self.search_results.clear();
            }
        }
    }

    /// Demo only: open a particular screen so it can be looked at (`--view <name>`).
    pub(in crate::ui) fn demo_view(&mut self, ctx: &egui::Context, view: &str) {
        for part in view.split(',') {
            match part.trim() {
                "light" => {
                    self.settings.theme = ThemeChoice::Light;
                    self.apply_theme(ctx);
                }
                "dark" => {
                    self.settings.theme = ThemeChoice::Dark;
                    self.apply_theme(ctx);
                }
                "settings" => self.apply_one(ctx, Action::OpenSettings),
                "netcheck" => self.netcheck_open = true,
                "verify" => self.verify = Some("demo-laptop".into()),
                "laptop" => self.apply_one(ctx, Action::SelectPeer("demo-laptop".into())),
                "multi" => {
                    self.multi = true;
                    self.multi_sel.insert("demo-build".into());
                    self.multi_sel.insert("demo-laptop".into());
                }
                "welcome" => self.active = None,
                "search" => {
                    self.search = "iis".into();
                    self.run_search();
                }
                "crop" => self.start_capture(ctx),
                "gallery" => self.open_gallery(true),
                "files" => self.open_file_browser(),
                "edit" => self.start_edit(ctx, "demo-3"),
                "home" => self.apply_one(ctx, Action::SelectPeer(super::homebot::HOME_BOT.into())),
                "run" => self.confirm_run = Some(("Get-Service -Name W3SVC, WAS | Format-Table Name, Status, StartType".into(), "demo-build".into(), false)),
                "attach-file" => {
                    self.composer.attachment = Some(Attachment {
                        label: "LAN-Command-Chat-1.0.5.apk".into(),
                        rx: None,
                        prepared: None,
                        thumb: None,
                        error: None,
                        file: Some((PathBuf::from("demo.apk"), "LAN-Command-Chat-1.0.5.apk".into(), 10_519_435)),
                    })
                }
                "list" => self.active = None,
                "msgmenu" => self.demo_message_menu(),
                "update" => self.demo_update(false),
                // What "… is online / went offline" looks like inside the app.
                "presence" => {
                    self.toast("Design Laptop is online", ToastKind::Ok);
                    self.toast("Lab PC 3 went offline", ToastKind::Info);
                }
                "update-dialog" => self.demo_update(true),
                v @ ("remote" | "remote-ask" | "remote-prompt" | "remote-host" | "remote-host-admin" | "remote-2fa" | "remote-warning" | "remote-type" | "remote-type-full") => self.demo_remote(ctx, v),
                "remove" => self.confirm_remove = Some(("demo-lab".into(), false)),
                "delete" => self.confirm_delete = Some("demo-5".into()),
                "build" => self.apply_one(ctx, Action::SelectPeer("demo-build".into())),
                "dnd" => self.settings.do_not_disturb = true,
                "compose" => {
                    self.composer.text = "netsh advfirewall show allprofiles state".into();
                    self.composer.command_mode = true;
                }
                "side-detached" => {
                    self.settings.cmd_side = true;
                    self.settings.cmd_detached = true;
                    self.composer.text = "Get-Service | Where-Object Status -eq 'Stopped'".into();
                    self.composer.command_mode = true;
                }
                "side" => {
                    self.settings.cmd_side = true;
                    self.composer.text = "# Restart the print spooler and show its state\nRestart-Service -Name Spooler -PassThru |\n    Select-Object Name, Status, StartType\nif ($?) {\n    Write-Host \"Done\" -ForegroundColor Green\n}".into();
                    self.composer.command_mode = true;
                }
                _ => {}
            }
        }
    }

    /// `--screenshot <file>`: after ~120 frames save the window as PNG and exit.
    pub(super) fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.opts.screenshot.clone() else { return };
        ctx.request_repaint();
        if self.frame >= 120 && !self.screenshot_requested {
            self.screenshot_requested = true;
            let done = self.screenshot_done.clone();
            let c = ctx.clone();
            ctx.request_screenshot(move |img| {
                let [w, h] = img.size;
                let mut buf = Vec::with_capacity(w * h * 4);
                for p in &img.pixels {
                    buf.extend_from_slice(&p.to_srgba_unmultiplied());
                }
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Some(out) = RgbaImage::from_raw(w as u32, h as u32, buf) {
                    let _ = out.save(&path);
                }
                done.store(true, Ordering::SeqCst);
                c.request_repaint();
            });
        }
        if self.screenshot_done.load(Ordering::SeqCst) || self.frame > 1200 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}
