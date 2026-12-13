//! Sending messages, retrying, attaching images and capturing the screen.

use super::*;
use lancc::imaging;
use lancc::protocol::{MsgKind, ReplyRef, WireMessage};
use lancc::store::Status;
use lancc::transport::{Body, SendTarget};
use lancc::now_ms;

/// Longest side of the crop preview texture (the sent image keeps full size).
const PREVIEW_SIDE: u32 = 2048;

/// Texture data for the crop screen, built off the UI thread.
fn capture_preview(img: &RgbaImage) -> egui::ColorImage {
    let t = imaging::thumbnail(img, PREVIEW_SIDE);
    egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw())
}

impl App {
    pub(super) fn send_targets(&self) -> Vec<String> {
        if self.multi { self.multi_sel.iter().cloned().collect() } else { self.active.iter().cloned().collect() }
    }

    pub(super) fn send_current(&mut self, as_command: bool) {
        if self.composer.editing.is_some() {
            self.finish_edit();
            return;
        }
        // The Home chat: typed commands go to Home Assistant.
        if !self.multi && self.active.as_deref().is_some_and(super::homebot::is_bot) {
            if self.composer.attachment.is_some() {
                self.toast("The home bot understands text only. Remove the attachment and write the command.", ToastKind::Info);
                return;
            }
            let text = self.composer.text.trim().to_string();
            if !text.is_empty() {
                self.send_to_bot(&text);
                self.composer.text.clear();
            }
            return;
        }
        let targets = self.send_targets();
        if targets.is_empty() {
            self.toast("Choose a computer first.", ToastKind::Warn);
            return;
        }
        let mut prepared: Option<Prepared> = None;
        let mut file: Option<(PathBuf, String, u64)> = None;
        if let Some(att) = &self.composer.attachment {
            if att.rx.is_some() {
                self.toast("The image is still being prepared — one moment…", ToastKind::Info);
                return;
            }
            prepared = att.prepared.clone();
            file = att.file.clone();
        }
        let raw = self.composer.text.trim_end().trim_start_matches('\n').to_string();
        if raw.trim().is_empty() && prepared.is_none() && file.is_none() {
            return;
        }
        // Command mode sends the text exactly as typed, as one command block, unless the person
        // used the code-block button themselves (then the text around the blocks stays text).
        let text = if (as_command || self.composer.command_mode) && !raw.trim().is_empty() && !markdown::has_fence(&raw) {
            markdown::wrap_as_command(&raw)
        } else {
            raw
        };
        let group_id = (targets.len() > 1).then(|| uuid::Uuid::new_v4().simple().to_string());
        let reply = self.composer.reply.clone().filter(|_| targets.len() == 1);
        let now = now_ms();
        let mut items = Vec::new();
        for peer_id in &targets {
            let id = uuid::Uuid::new_v4().simple().to_string();
            let mut file_name = None;
            let (kind, image_file, w, h, bytes, body) = if let Some((src, name, _)) = &file {
                // Keep a copy in the history: it's what is sent (and re-sent by Retry).
                match self.store.copy_file_in(&id, name, src) {
                    Ok((stored, size)) => {
                        file_name = Some(name.clone());
                        (MsgKind::File, None, 0, 0, size, Body::File(stored))
                    }
                    Err(e) => {
                        self.toast(format!("Couldn't read the file: {e}"), ToastKind::Warn);
                        return;
                    }
                }
            } else {
                match &prepared {
                    Some(p) => (
                        MsgKind::Image,
                        self.store.save_image(&id, &p.bytes, p.mime).ok(),
                        p.width,
                        p.height,
                        p.bytes.len() as u64,
                        Body::Bytes(Arc::new(p.bytes.clone())),
                    ),
                    None => (MsgKind::Text, None, 0, 0, 0, Body::empty()),
                }
            };
            let rec = MessageRecord {
                id: id.clone(),
                peer_id: peer_id.clone(),
                outgoing: true,
                kind,
                text: text.clone(),
                image_file,
                image_w: w,
                image_h: h,
                image_bytes: bytes,
                status: Status::Sending,
                error: String::new(),
                ts: now,
                reply_to: reply.as_ref().map(|r| r.0.clone()),
                reply_snippet: reply.as_ref().map(|r| r.1.clone()),
                group_id: group_id.clone(),
                file_name,
                edited_at: 0,
            };
            let _ = self.store.insert_message(&rec);
            if let Some(c) = self.convs.get_mut(peer_id) {
                c.push(UiMsg::new(rec.clone()));
            }
            if let Some(p) = self.peer_mut(peer_id) {
                p.rec.last_activity = now;
            }
            self.save_peer(peer_id);
            self.dispatch(&rec, body);
            items.push((peer_id.clone(), id));
        }
        if targets.len() > 1 {
            let snippet = if let Some((_, name, _)) = &file {
                format!("{} {name}", super::files::file_icon(name))
            } else if text.trim().is_empty() {
                "📷 Screenshot".to_string()
            } else {
                markdown::snippet(&text, 90)
            };
            self.group_log.push(GroupSend { ts: now, snippet, items });
        }
        self.composer.text.clear();
        self.composer.attachment = None;
        self.composer.reply = None;
        // Command mode stays on after sending (the next command is often on its way).
    }

    /// Send just the attachment of a file dropped on a device, keeping whatever is written in
    /// the box as a draft. A picture is still being prepared: it goes out once it's ready.
    pub(super) fn send_attachment_now(&mut self) {
        if self.composer.attachment.as_ref().is_some_and(|a| a.rx.is_some()) {
            self.send_after_attach = true;
        } else if self.composer.attachment.is_some() {
            let draft = std::mem::take(&mut self.composer.text);
            self.send_current(false);
            self.composer.text = draft;
        }
    }

    pub(super) fn dispatch(&mut self, rec: &MessageRecord, body: Body) {
        if self.opts.demo {
            let _ = self.store.set_status(&rec.id, Status::Delivered, "");
            if let Some(m) = self.find_msg_mut(&rec.id) {
                m.rec.status = Status::Delivered;
            }
            return;
        }
        let Some(peer) = self.peer(&rec.peer_id).cloned() else { return };
        let Some(addr) = peer.addr() else {
            let err = format!("No network address is known for {} yet.", peer.name());
            let _ = self.store.set_status(&rec.id, Status::Failed, &err);
            if let Some(m) = self.find_msg_mut(&rec.id) {
                m.rec.status = Status::Failed;
                m.rec.error = err;
            }
            return;
        };
        let wire = WireMessage {
            msg_id: rec.id.clone(),
            kind: rec.kind,
            text: rec.text.clone(),
            sent_at: rec.ts,
            image_mime: rec
                .image_file
                .as_ref()
                .map(|f| if f.ends_with(".jpg") { "image/jpeg".into() } else { "image/png".into() }),
            image_w: rec.image_w,
            image_h: rec.image_h,
            body_len: body.len(),
            reply_to: rec
                .reply_to
                .clone()
                .map(|id| ReplyRef { msg_id: id, snippet: rec.reply_snippet.clone().unwrap_or_default() }),
            group_id: rec.group_id.clone(),
            file_name: rec.file_name.clone(),
            edit_of: None,
        };
        let len = body.len();
        if len > 0 {
            self.send_progress.insert(rec.id.clone(), (0, len));
        }
        if let Some(net) = &self.net {
            net.node.send_body(SendTarget { device_id: rec.peer_id.clone(), addr }, wire, body);
        }
    }

    pub(super) fn retry(&mut self, msg_id: &str) {
        // A chat let go of to save memory: the message comes from the database.
        let rec = self
            .find_msg_mut(msg_id)
            .map(|m| {
                m.rec.status = Status::Sending;
                m.rec.error.clear();
                m.rec.clone()
            })
            .or_else(|| self.store.message(msg_id));
        let Some(rec) = rec else { return };
        if super::homebot::is_bot(&rec.peer_id) {
            self.retry_bot(msg_id);
            return;
        }
        let _ = self.store.set_status(msg_id, Status::Sending, "");
        let body = match &rec.file_name {
            Some(name) => Body::File(self.store.file_path(&rec.id, name)),
            None => Body::Bytes(Arc::new(rec.image_file.as_ref().and_then(|f| self.store.read_image(f)).unwrap_or_default())),
        };
        self.dispatch(&rec, body);
    }

    pub(super) fn attach_rgba(&mut self, img: RgbaImage, label: &str) {
        let (tx, rx) = unbounded();
        std::thread::spawn(move || {
            let res = imaging::prepare(&img).map_err(|e| e.to_string()).map(|p| {
                let t = imaging::thumbnail(&img, 160);
                let ci = egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw());
                (p, ci)
            });
            let _ = tx.send(res);
        });
        self.composer.attachment =
            Some(Attachment { label: label.to_string(), rx: Some(rx), prepared: None, thumb: None, error: None, file: None });
        self.focus_composer = true;
    }

    pub(super) fn attach_bytes(&mut self, bytes: Vec<u8>, label: &str) {
        match imaging::decode(&bytes) {
            Ok(img) => self.attach_rgba(img, label),
            Err(_) => self.toast(
                "That file isn't an image LAN Command Chat can send (PNG, JPEG, BMP, GIF or WebP).",
                ToastKind::Warn,
            ),
        }
    }

    pub(super) fn start_capture(&mut self, ctx: &egui::Context) {
        if self.capture_rx.is_some() {
            return;
        }
        if cfg!(target_os = "android") || (self.mobile && self.opts.demo && self.opts.view.as_deref() != Some("crop")) {
            // Phones can't be captured from inside an app without extra system
            // prompts: take the screenshot with the phone's buttons, then pick it.
            self.open_gallery(true);
            self.toast("Take a screenshot with your phone's buttons, then tap it here.", ToastKind::Info);
            return;
        }
        let (tx, rx) = unbounded();
        if self.opts.demo {
            let img = imaging::sample_screenshot(1600, 900, now_ms() as u32);
            let ci = capture_preview(&img);
            let _ = tx.send(Ok((img, ci)));
            self.capture_rx = Some(rx);
            return;
        }
        // Hide this window so it isn't in the picture, capture, then come back.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        let c = ctx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(450));
            let r = platform::capture_screen()
                .map(|img| {
                    let ci = capture_preview(&img);
                    (img, ci)
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(r);
            c.request_repaint();
        });
        self.capture_rx = Some(rx);
    }

    /// A texture for a stored image, decoded in the background on first use.
    /// Only the most recently used ones stay cached: an evicted one is decoded again.
    pub(super) fn texture(&self, ctx: &egui::Context, file: &str, max: u32) -> Option<Result<TextureHandle, ()>> {
        let key = format!("{file}@{max}");
        let mut tex = self.textures.borrow_mut();
        match tex.cache(max).get_mut(&key) {
            Some(TexState::Ready(t)) => return Some(Ok(t.clone())),
            Some(TexState::Failed) => return Some(Err(())),
            Some(TexState::Loading) => return None,
            None => {}
        }
        tex.cache(max).insert(key.clone(), TexState::Loading);
        // The in-memory store keeps bytes in a thread-local, so only files are read on the
        // decoding thread.
        let path = self.store.image_path(file);
        let mem = if path.is_none() { self.store.read_image(file) } else { None };
        let tx = tex.tx.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let bytes = match path {
                Some(p) => std::fs::read(p).ok(),
                None => mem,
            };
            let res = bytes.ok_or_else(|| "missing".to_string()).and_then(|b| {
                imaging::decode(&b).map_err(|e| e.to_string()).map(|img| {
                    let t = imaging::thumbnail(&img, max);
                    egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw())
                })
            });
            let _ = tx.send((key, max, res));
            c.request_repaint();
        });
        None
    }
}
