//! Starting the network services and reacting to what they report.

use super::*;
use lancc::crypto::to_hex;
use lancc::discovery::{DiscoveryConfig, local_ipv4};
use lancc::netcheck::{self, Check, NetState};
use lancc::protocol::{Announce, AnnounceKind, MsgKind, WireMessage};
use lancc::store::Status;
use lancc::{APP_NAME, DISCOVERY_PORT, now_ms};

impl App {
    /// Where to accept messages: the Wi-Fi address on phones, every adapter on PCs.
    fn listen_addr(&self) -> SocketAddr {
        match self.wifi {
            Some((ip, _)) if cfg!(target_os = "android") => SocketAddr::new(IpAddr::V4(ip), self.settings.port),
            _ => Node::lan_bind(self.settings.port),
        }
    }

    /// Discovery settings: broadcast everywhere on PCs, only on Wi-Fi on phones.
    fn discovery_config(&self) -> DiscoveryConfig {
        let mut cfg = DiscoveryConfig::lan(DISCOVERY_PORT);
        if cfg!(target_os = "android")
            && let Some((ip, mask)) = self.wifi
        {
            cfg.use_broadcast = false;
            cfg.targets = vec![
                SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::BROADCAST), DISCOVERY_PORT),
                SocketAddr::new(IpAddr::V4(lancc::discovery::directed_broadcast(ip, mask)), DISCOVERY_PORT),
            ];
        }
        cfg
    }

    /// Phone app: the current Wi-Fi address, after routing the app's traffic through Wi-Fi.
    fn detect_wifi(&mut self) -> Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)> {
        let found = lancc::discovery::wifi_ipv4().first().map(|(_, ip, mask)| (*ip, *mask));
        #[cfg(target_os = "android")]
        if found.is_some() {
            lancc::android::acquire_multicast_lock();
            lancc::android::bind_process_to_wifi();
        }
        found
    }

    /// Phone app: start, stop or restart networking when Wi-Fi comes and goes.
    pub(super) fn watch_wifi(&mut self, ctx: &egui::Context) {
        if !cfg!(target_os = "android") || self.opts.demo || self.wifi_checked.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.wifi_checked = Instant::now();
        let now = lancc::discovery::wifi_ipv4().first().map(|(_, ip, mask)| (*ip, *mask));
        if now.map(|w| w.0) != self.wifi.map(|w| w.0) {
            if let Some(net) = self.net.take() {
                if let Some(d) = &net.discovery {
                    d.stop();
                }
                net.node.stop();
                std::thread::sleep(Duration::from_millis(80));
            }
            self.start_net(ctx);
            match self.wifi {
                Some((ip, _)) => self.toast(format!("Connected to Wi-Fi ({ip}). Looking for computers…"), ToastKind::Ok),
                None => self.toast("Wi-Fi disconnected. LAN Command Chat works only on local Wi-Fi.", ToastKind::Warn),
            }
        }
    }

    pub(super) fn start_net(&mut self, ctx: &egui::Context) {
        if cfg!(target_os = "android") {
            self.wifi = self.detect_wifi();
            match self.wifi {
                Some((ip, _)) => self.my_ip = ip.to_string(),
                None => {
                    // Wi-Fi only: wait for a Wi-Fi network (watch_wifi checks again).
                    self.my_ip = "no Wi-Fi".into();
                    self.net = None;
                    return;
                }
            }
        }
        let waker: Waker = {
            let c = ctx.clone();
            Arc::new(move || c.request_repaint())
        };
        let trust: TrustMap = Arc::new(Mutex::new(
            self.peers
                .iter()
                .filter(|p| !p.rec.key.is_empty())
                .map(|p| (p.rec.device_id.clone(), p.rec.key.clone()))
                .collect(),
        ));
        let hello = Arc::new(Mutex::new(HandshakeHello {
            device_id: self.identity.device_id.clone(),
            name: self.settings.display_name.clone(),
            host: lancc::computer_name(),
            port: self.settings.port,
            os: lancc::protocol::this_os(),
        }));
        let (node_tx, node_rx) = self.event_channel(waker.clone());
        let (disc_tx, disc_rx) = unbounded();
        let node = Node::start(
            self.listen_addr(),
            self.identity.clone(),
            hello.clone(),
            trust.clone(),
            node_tx.clone(),
            waker.clone(),
        );
        // Arriving files are written next to the history, so they can simply be moved in.
        node.set_incoming_dir(self.store.incoming_dir());
        let mut announce = Announce::new(
            AnnounceKind::Hello,
            &self.identity.device_id,
            &self.settings.display_name,
            &lancc::computer_name(),
            self.settings.port,
            &to_hex(&self.identity.public),
        );
        announce.two_fa = self.announces_two_fa();
        announce.dnd = self.settings.do_not_disturb;
        // So the others can turn this PC on while it's off (Windows only).
        announce.mac = lancc::wol::own_mac().unwrap_or_default();
        // So the others know before any session that this PC can share one app (Windows only).
        announce.apps = cfg!(windows);
        let (discovery, discovery_error) =
            match Discovery::start(self.discovery_config(), announce, disc_tx, waker.clone()) {
                Ok(d) => (Some(d), None),
                Err(e) => (None, Some(e.to_string())),
            };
        // Ask known PCs directly too (helps on networks that drop broadcasts).
        if let Some(d) = &discovery {
            for p in &self.peers {
                if let Ok(ip) = p.rec.ip.parse() {
                    d.probe(ip);
                }
            }
        }
        self.net = Some(Net {
            node,
            discovery,
            hello,
            trust,
            node_tx,
            node_rx,
            disc_rx,
            waker,
            listening: false,
            listen_error: None,
            port_in_use: false,
            discovery_error,
        });
    }

    /// The channel network events travel on. On phones a small relay in between posts
    /// a notification when a message arrives while the app is in the background
    /// (the screen isn't drawn then, so the UI can't do it).
    fn event_channel(&self, waker: Waker) -> (Sender<NodeEvent>, Receiver<NodeEvent>) {
        let (ui_tx, ui_rx) = unbounded();
        if !cfg!(target_os = "android") {
            return (ui_tx, ui_rx);
        }
        let (raw_tx, raw_rx) = unbounded::<NodeEvent>();
        let gate = self.notify_gate.clone();
        std::thread::spawn(move || {
            for ev in raw_rx {
                if let NodeEvent::Incoming { from, msg, .. } = &ev
                    && msg.kind != MsgKind::Delete
                    && msg.kind != MsgKind::Edit
                    && gate.allowed()
                    && gate.in_background()
                {
                    let body = if msg.kind == MsgKind::Image {
                        "📷 Sent a screenshot".to_string()
                    } else if msg.kind == MsgKind::File {
                        format!("📄 Sent a file: {}", msg.file_name.as_deref().unwrap_or("file"))
                    } else {
                        markdown::snippet(&msg.text, 140)
                    };
                    #[cfg(target_os = "android")]
                    lancc::android::notify(gate.next_id(), &from.name, &body);
                    let _ = (&from, &body);
                }
                if ui_tx.send(ev).is_err() {
                    return;
                }
                waker();
            }
        });
        (raw_tx, ui_rx)
    }

    pub(super) fn restart_listener(&mut self) {
        let addr = self.listen_addr();
        let Some(net) = &mut self.net else { return };
        net.node.stop();
        net.hello.lock().unwrap().port = self.settings.port;
        std::thread::sleep(Duration::from_millis(80));
        net.node = Node::start(
            addr,
            self.identity.clone(),
            net.hello.clone(),
            net.trust.clone(),
            net.node_tx.clone(),
            net.waker.clone(),
        );
        net.node.set_incoming_dir(self.store.incoming_dir());
        let port = self.settings.port;
        if let Some(d) = &net.discovery {
            d.update(|a| a.port = port);
        }
    }

    pub(super) fn net_state(&self) -> NetState {
        let wifi_only = cfg!(target_os = "android");
        let ips: Vec<std::net::Ipv4Addr> = if wifi_only {
            self.wifi.map(|w| vec![w.0]).unwrap_or_default()
        } else {
            local_ipv4().into_iter().map(|(_, ip, _)| ip).collect()
        };
        match &self.net {
            None if !self.opts.demo => NetState {
                port: self.settings.port,
                local_ips: ips,
                seconds_running: self.started.elapsed().as_secs(),
                wifi_only,
                ..Default::default()
            },
            Some(n) => NetState {
                wifi_only,
                port: self.settings.port,
                listening: n.listening,
                listen_error: n.listen_error.clone(),
                port_in_use: n.port_in_use,
                discovery_ok: n.discovery.is_some(),
                discovery_error: n.discovery_error.clone(),
                local_ips: ips,
                peers_online: self.peers.iter().filter(|p| p.online() && !super::homebot::is_bot(&p.rec.device_id)).count(),
                seconds_running: self.started.elapsed().as_secs(),
            },
            None => NetState {
                port: self.settings.port,
                listening: true,
                discovery_ok: true,
                local_ips: if self.opts.demo { vec![std::net::Ipv4Addr::new(192, 168, 1, 20)] } else { ips },
                peers_online: 1,
                seconds_running: 0,
                ..Default::default()
            },
        }
    }

    pub(super) fn checks(&self) -> Vec<Check> {
        netcheck::diagnose(&self.net_state(), self.fw.as_ref())
    }

    pub(super) fn start_firewall_query(&mut self) {
        if self.opts.demo || cfg!(target_os = "android") || self.fw_rx.is_some() {
            return;
        }
        let (tx, rx) = unbounded();
        let exe = platform::current_exe();
        std::thread::spawn(move || {
            let _ = tx.send(netcheck::query_firewall(&exe));
        });
        self.fw_rx = Some(rx);
    }

    /// Process everything that arrived from the network and background jobs.
    pub(super) fn pump(&mut self, ctx: &egui::Context) {
        self.pump_search(ctx);
        self.pump_bot(ctx);
        self.pump_remote(ctx);
        self.pump_updates(ctx);
        self.watch_wifi(ctx);
        self.retry_pending_deletes();
        let disc: Vec<DiscoveryEvent> = self.net.as_ref().map(|n| n.disc_rx.try_iter().collect()).unwrap_or_default();
        for ev in disc {
            match ev {
                DiscoveryEvent::Seen { announce, ip } => self.on_seen(announce, ip),
                DiscoveryEvent::Gone { device_id } => {
                    if let Some(p) = self.peer_mut(&device_id) {
                        p.seen = None;
                    }
                }
            }
        }
        let evs: Vec<NodeEvent> = self.net.as_ref().map(|n| n.node_rx.try_iter().collect()).unwrap_or_default();
        for ev in evs {
            self.on_node_event(ctx, ev);
        }
        if let Some(rx) = &self.fw_rx
            && let Ok(fw) = rx.try_recv()
        {
            self.fw = Some(fw);
            self.fw_rx = None;
        }
        if !self.fw_started && !self.opts.demo && self.started.elapsed() > Duration::from_secs(3) {
            self.fw_started = true;
            self.start_firewall_query();
        }
        // Screen capture finished
        if let Some(rx) = &self.capture_rx
            && let Ok(result) = rx.try_recv()
        {
            self.capture_rx = None;
            if !self.opts.demo {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            match result {
                Ok((img, ci)) => {
                    let tex = ctx.load_texture("capture", ci, egui::TextureOptions::LINEAR);
                    self.crop = Some(CropState { full: img, tex, drag_start: None, sel: None });
                }
                Err(e) => self.toast(format!("Screenshot failed: {e}"), ToastKind::Warn),
            }
        }
        // Image textures decoded in the background
        {
            let mut tex = self.textures.borrow_mut();
            let done: Vec<_> = tex.rx.try_iter().collect();
            for (key, max, res) in done {
                let state = match res {
                    Ok(ci) => TexState::Ready(ctx.load_texture(&key, ci, egui::TextureOptions::LINEAR)),
                    Err(_) => TexState::Failed,
                };
                tex.cache(max).insert(key, state);
            }
        }
        // Attachment compression
        if let Some(att) = &mut self.composer.attachment
            && let Some(rx) = &att.rx
            && let Ok(res) = rx.try_recv()
        {
            att.rx = None;
            match res {
                Ok((p, thumb)) => {
                    att.thumb = Some(ctx.load_texture("attachment", thumb, egui::TextureOptions::LINEAR));
                    att.prepared = Some(p);
                }
                Err(e) => att.error = Some(e),
            }
        }
        // A file dropped on a device waits for its picture, then goes out.
        if std::mem::take(&mut self.send_after_attach) {
            self.send_attachment_now();
        }
        // Window title shows the unread count
        let unread = self.unread_total();
        let title = if unread > 0 { format!("({unread}) {APP_NAME}") } else { APP_NAME.to_string() };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
        // "… is online" / "… went offline".
        self.watch_presence(ctx);
        // Keep "online" dots and relative times fresh.
        ctx.request_repaint_after(Duration::from_secs(2));
    }

    fn on_seen(&mut self, a: Announce, ip: IpAddr) {
        // Phone app: only devices on the same Wi-Fi network.
        if cfg!(target_os = "android")
            && let (Some((wip, mask)), IpAddr::V4(v4)) = (self.wifi, ip)
            && !lancc::discovery::in_subnet(v4, wip, mask)
        {
            return;
        }
        // Computers removed from the list stay out of it, unless the person just
        // added this address again with "Add PC by address".
        if self.hidden.contains(&a.device_id) {
            if self.unhide_ip == Some(ip) {
                self.unhide_peer(&a.device_id);
            } else {
                return;
            }
        }
        let now = now_ms();
        let key = lancc::crypto::from_hex(&a.key).unwrap_or_default();
        let ip_s = ip.to_string();
        // Its other addresses that this device can reach too (same network).
        let visible = self.visible_addrs(&a.addrs);
        if let Some(p) = self.peer_mut(&a.device_id) {
            let moved = p.note_addrs(&visible, ip);
            p.two_fa = a.two_fa;
            p.dnd = a.dnd;
            p.announces_apps = a.apps;
            let changed = p.rec.name != a.name
                || p.rec.host != a.host
                || moved
                || p.rec.port != a.port
                || (!a.os.is_empty() && p.rec.os != a.os)
                || (!a.mac.is_empty() && p.rec.mac != a.mac);
            if !a.os.is_empty() {
                p.rec.os = a.os.clone();
            }
            if !a.mac.is_empty() {
                p.rec.mac = a.mac.clone();
            }
            p.rec.name = a.name;
            p.rec.host = a.host;
            p.rec.port = a.port;
            p.rec.last_seen = now;
            p.seen = Some(Instant::now());
            p.announced_key = key;
            if changed || p.last_db_write.elapsed() > Duration::from_secs(60) {
                let id = p.rec.device_id.clone();
                self.save_peer(&id);
            }
        } else {
            let rec = PeerRecord {
                device_id: a.device_id.clone(),
                name: a.name,
                host: a.host,
                ip: ip_s,
                port: a.port,
                key: Vec::new(),
                verified: false,
                first_seen: now,
                last_seen: now,
                last_activity: 0,
                os: a.os.clone(),
                mac: a.mac.clone(),
            };
            let mut p = Peer::new(rec);
            p.seen = Some(Instant::now());
            p.announced_key = key;
            p.two_fa = a.two_fa;
            p.dnd = a.dnd;
            p.announces_apps = a.apps;
            p.preferred = self.store.get(&format!("pref_ip:{}", a.device_id)).and_then(|s| s.parse().ok());
            p.note_addrs(&visible, ip);
            self.peers.push(p);
            self.save_peer(&a.device_id);
        }
    }

    /// The announced addresses this device can reach: those on one of its own networks.
    fn visible_addrs(&mut self, announced: &[String]) -> Vec<IpAddr> {
        if announced.is_empty() {
            return Vec::new();
        }
        if self.local_nets.0.elapsed() > Duration::from_secs(30) {
            let nets: Vec<(std::net::Ipv4Addr, std::net::Ipv4Addr)> = if cfg!(target_os = "android") {
                self.wifi.into_iter().collect() // the phone app works on Wi-Fi only
            } else {
                lancc::discovery::local_ipv4().into_iter().map(|(_, ip, mask)| (ip, mask)).collect()
            };
            self.local_nets = (Instant::now(), nets);
        }
        announced
            .iter()
            .take(8)
            .filter_map(|s| s.parse::<std::net::Ipv4Addr>().ok())
            .filter(|v4| !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified())
            .filter(|v4| self.local_nets.1.iter().any(|(net, mask)| lancc::discovery::in_subnet(*v4, *net, *mask)))
            .map(IpAddr::V4)
            .collect()
    }

    /// The person chose which of a device's addresses to use (None = automatic).
    pub(super) fn prefer_ip(&mut self, id: &str, ip: Option<IpAddr>) {
        if !self.opts.demo {
            let _ = self.store.set(&format!("pref_ip:{id}"), &ip.map(|i| i.to_string()).unwrap_or_default());
        }
        let Some(p) = self.peer_mut(id) else { return };
        p.preferred = ip;
        if let Some(ip) = ip {
            p.rec.ip = ip.to_string();
        }
        let name = p.name().to_string();
        self.save_peer(id);
        self.toast(
            match ip {
                Some(ip) => format!("{name}: messages, files and remote control now use {ip}."),
                None => format!("{name}: the address is chosen automatically."),
            },
            ToastKind::Ok,
        );
    }

    /// Our announcement says "protected by two-step verification" (remote control on, with an
    /// authenticator code required).
    pub(super) fn announces_two_fa(&self) -> bool {
        cfg!(windows) && self.settings.remote_allowed && !self.settings.remote_totp.is_empty()
    }

    /// Make sure a device that contacted us appears in the list.
    fn touch_peer(&mut self, hello: &HandshakeHello, ip: IpAddr) {
        if self.hidden.contains(&hello.device_id) {
            return; // removed from the list; a real message brings it back (see Incoming)
        }
        let now = now_ms();
        if self.peer(&hello.device_id).is_none() {
            let rec = PeerRecord {
                device_id: hello.device_id.clone(),
                name: hello.name.clone(),
                host: hello.host.clone(),
                ip: ip.to_string(),
                port: hello.port,
                key: Vec::new(),
                verified: false,
                first_seen: now,
                last_seen: now,
                last_activity: 0,
                os: hello.os.clone(),
                mac: String::new(),
            };
            self.peers.push(Peer::new(rec));
        }
        if let Some(p) = self.peer_mut(&hello.device_id) {
            p.rec.name = hello.name.clone();
            p.rec.host = hello.host.clone();
            p.note_addrs(&[], ip);
            p.rec.port = hello.port;
            if !hello.os.is_empty() {
                p.rec.os = hello.os.clone();
            }
            p.rec.last_seen = now;
            p.seen = Some(Instant::now());
        }
    }

    fn on_node_event(&mut self, ctx: &egui::Context, ev: NodeEvent) {
        match ev {
            NodeEvent::Listening { .. } => {
                if let Some(n) = &mut self.net {
                    n.listening = true;
                    n.listen_error = None;
                    n.port_in_use = false;
                }
            }
            NodeEvent::ListenFailed { error, in_use, port } => {
                if let Some(n) = &mut self.net {
                    n.listening = false;
                    n.listen_error = Some(error);
                    n.port_in_use = in_use;
                }
                self.toast(
                    format!("This PC can't receive messages on port {port}. Open Network check for help."),
                    ToastKind::Warn,
                );
            }
            NodeEvent::NewPeerPinned { hello, ip, key } => {
                self.touch_peer(&hello, ip);
                if let Some(p) = self.peer_mut(&hello.device_id) {
                    p.rec.key = key;
                    p.rec.verified = false;
                }
                self.save_peer(&hello.device_id);
            }
            NodeEvent::KeyMismatch { hello, ip, key } => {
                self.touch_peer(&hello, ip);
                let name = hello.name.clone();
                if let Some(p) = self.peer_mut(&hello.device_id) {
                    p.mismatch = Some(key);
                }
                self.toast(
                    format!("Security warning: {name}'s security key changed. Messages are blocked until you confirm it."),
                    ToastKind::Warn,
                );
            }
            NodeEvent::IncomingStarted { msg_id, device_id, total, kind } => {
                self.incoming_progress.insert(msg_id, (device_id, 0, total, kind == MsgKind::File));
            }
            NodeEvent::IncomingProgress { msg_id, device_id, received, total } => {
                let is_file = self.incoming_progress.get(&msg_id).is_some_and(|e| e.3);
                self.incoming_progress.insert(msg_id, (device_id, received, total, is_file));
            }
            NodeEvent::IncomingFailed { msg_id, device_id, .. } => {
                let what = if self.incoming_progress.remove(&msg_id).is_some_and(|e| e.3) { "A file" } else { "An image" };
                let name = self.peer(&device_id).map(|p| p.name().to_string()).unwrap_or_default();
                self.toast(format!("{what} from {name} didn't finish arriving."), ToastKind::Warn);
            }
            NodeEvent::Incoming { from, ip, msg, body, key, file } => {
                self.incoming_progress.remove(&msg.msg_id);
                if msg.kind == MsgKind::Delete {
                    // "Delete for everyone" from the other device.
                    self.apply_delete_notice(&from.device_id, &msg.text);
                    return;
                }
                if msg.kind == MsgKind::Edit {
                    // The other device edited a message it sent us.
                    let target = msg.edit_of.clone().unwrap_or_default();
                    self.apply_edit_notice(&from.device_id, &target, &msg.text);
                    return;
                }
                if self.hidden.contains(&from.device_id) {
                    // A removed computer wrote again: it comes back into the list.
                    self.unhide_peer(&from.device_id);
                    self.touch_peer(&from, ip);
                    if let Some(p) = self.peer_mut(&from.device_id) {
                        p.rec.key = key;
                    }
                    self.save_peer(&from.device_id);
                } else {
                    self.touch_peer(&from, ip);
                }
                self.receive(ctx, &from.device_id, msg, body, file);
            }
            NodeEvent::RemoteRequest { from, ip, request, channel, .. } => {
                // Another computer asks to see (and control) this screen.
                self.touch_peer(&from, ip);
                self.on_remote_request(ctx, from, ip, request, channel);
            }
            NodeEvent::SendProgress { msg_id, sent, total, .. } => {
                self.send_progress.insert(msg_id, (sent, total));
            }
            NodeEvent::SendDone { msg_id, device_id, result } => {
                if self.delete_notice_done(&msg_id, result.is_ok()) {
                    return;
                }
                if self.edit_notice_done(&msg_id, result.is_ok()) {
                    return;
                }
                self.send_progress.remove(&msg_id);
                let name = self.peer(&device_id).map(|p| p.name().to_string()).unwrap_or_else(|| "the other PC".into());
                let (status, error) = match &result {
                    Ok(()) => (Status::Delivered, String::new()),
                    Err(f) => (Status::Failed, f.friendly(&name)),
                };
                let _ = self.store.set_status(&msg_id, status, &error);
                if let Some(m) = self.find_msg_mut(&msg_id) {
                    m.rec.status = status;
                    m.rec.error = error;
                }
                if result.is_ok()
                    && let Some(p) = self.peer_mut(&device_id)
                {
                    p.seen = Some(Instant::now());
                }
            }
        }
    }

    fn receive(&mut self, ctx: &egui::Context, peer_id: &str, msg: WireMessage, body: Vec<u8>, file: Option<PathBuf>) {
        // A chat that isn't open isn't loaded just for this: it reads the message from the
        // database when it is opened.
        let known = match self.convs.get(peer_id) {
            Some(c) => c.iter().any(|m| m.rec.id == msg.msg_id),
            None => self.store.message(&msg.msg_id).is_some(),
        };
        if known {
            if let Some(f) = file {
                let _ = std::fs::remove_file(f);
            }
            return;
        }
        let now = now_ms();
        let mut image_file = None;
        if msg.kind == MsgKind::Image && !body.is_empty() {
            let mime = msg.image_mime.clone().unwrap_or_else(|| "image/png".into());
            image_file = self.store.save_image(&msg.msg_id, &body, &mime).ok();
        }
        // Files: move the received file into the history folder under its (safe) name.
        let mut file_name = None;
        let mut size = body.len() as u64;
        if msg.kind == MsgKind::File
            && let Some(tmp) = &file
        {
            let name = lancc::protocol::sanitize_file_name(msg.file_name.as_deref().unwrap_or("file"));
            match self.store.adopt_file(&msg.msg_id, &name, tmp) {
                Ok((_, s)) => {
                    size = s;
                    file_name = Some(name);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(tmp);
                    self.toast(format!("A file arrived but couldn't be saved: {e}"), ToastKind::Warn);
                    return;
                }
            }
        }
        let rec = MessageRecord {
            id: msg.msg_id.clone(),
            peer_id: peer_id.to_string(),
            outgoing: false,
            kind: msg.kind,
            text: msg.text.clone(),
            image_file,
            image_w: msg.image_w,
            image_h: msg.image_h,
            image_bytes: size,
            status: Status::Received,
            error: String::new(),
            ts: now,
            reply_to: msg.reply_to.as_ref().map(|r| r.msg_id.clone()),
            reply_snippet: msg.reply_to.as_ref().map(|r| r.snippet.clone()),
            group_id: msg.group_id.clone(),
            file_name,
            edited_at: 0,
        };
        let file_text = (rec.kind == MsgKind::File).then(|| super::files::file_snippet(&rec));
        let _ = self.store.insert_message(&rec);
        if let Some(c) = self.convs.get_mut(peer_id) {
            c.push(UiMsg::new(rec));
        }
        let focused = Self::window_focused(ctx);
        let viewing = focused && self.active.as_deref() == Some(peer_id) && !self.multi;
        let name;
        {
            let Some(p) = self.peer_mut(peer_id) else { return };
            p.rec.last_activity = now;
            if !viewing {
                p.unread += 1;
            }
            name = p.name().to_string();
        }
        self.save_peer(peer_id);
        if !viewing && !self.settings.do_not_disturb {
            let body_text = if let Some(t) = file_text {
                format!("Sent a file: {t}")
            } else if msg.kind == MsgKind::Image {
                let cap = markdown::snippet(&msg.text, 100);
                if cap.is_empty() { "📷 Sent a screenshot".to_string() } else { format!("📷 {cap}") }
            } else {
                markdown::snippet(&msg.text, 140)
            };
            if !focused {
                if self.settings.notifications {
                    self.notify(ctx, &name, &body_text, Some(peer_id));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            } else {
                self.toast(format!("{name}: {body_text}"), ToastKind::Info);
            }
        }
    }

    /// A desktop notification. Clicking it shows the window and opens the chat with `peer`
    /// (a device id; None just shows the window).
    pub(super) fn notify(&mut self, ctx: &egui::Context, title: &str, body: &str, peer: Option<&str>) {
        if self.opts.demo {
            return;
        }
        if !self.toast_identity_ready {
            self.toast_identity_ready = true;
            register_toast_identity(&self.store);
        }
        let title = title.to_string();
        let body = body.to_string();
        // Phones: the event relay (see `event_channel`) posts the notification.
        #[cfg(not(target_os = "android"))]
        {
            let (tx, ctx, peer) = (self.toast_click.0.clone(), ctx.clone(), peer.map(str::to_string));
            std::thread::spawn(move || {
                let shown = notify_rust::Notification::new().app_id(TOAST_APP_ID).appname(APP_NAME).summary(&title).body(&body).show();
                // Waits until the pop-up is clicked, closed or timed out (Windows).
                #[cfg(windows)]
                if let Ok(handle) = shown {
                    let _ = handle.wait_for_response(|r: &notify_rust::NotificationResponse| {
                        if matches!(r, notify_rust::NotificationResponse::Default) {
                            let _ = tx.send(peer);
                            ctx.request_repaint();
                        }
                    });
                }
                #[cfg(not(windows))]
                let _ = (shown, tx, ctx, peer);
            });
        }
        #[cfg(target_os = "android")]
        let _ = (ctx, title, body, peer);
    }
}

/// Register a display name and icon for Windows notifications (current user only, no admin).
fn register_toast_identity(store: &Store) {
    #[cfg(windows)]
    {
        let icon = store.config_dir().map(|d| d.join("icon.png"));
        if let Some(icon) = &icon {
            let ic = theme::app_icon();
            if let Some(img) = RgbaImage::from_raw(ic.width, ic.height, ic.rgba) {
                let _ = img.save(icon);
            }
        }
        let key = format!("HKCU\\Software\\Classes\\AppUserModelId\\{TOAST_APP_ID}");
        let _ = platform::hidden_command("reg.exe")
            .args(["add", &key, "/v", "DisplayName", "/t", "REG_SZ", "/d", APP_NAME, "/f"])
            .status();
        if let Some(icon) = icon {
            let _ = platform::hidden_command("reg.exe")
                .args(["add", &key, "/v", "IconUri", "/t", "REG_SZ", "/d", &icon.display().to_string(), "/f"])
                .status();
        }
    }
    #[cfg(not(windows))]
    let _ = store;
}
