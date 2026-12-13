//! Editing a sent message afterwards. The new text replaces the old one here and is
//! sent to the other device as an encrypted "edited" notice; if that device is offline
//! the edit waits and is sent when it is back. Messages show "edited" afterwards.

use super::*;
use lancc::protocol::{MsgKind, WireMessage};
use lancc::transport::SendTarget;

impl App {
    /// Start editing one of your own messages: its text goes into the message box.
    pub(super) fn start_edit(&mut self, ctx: &egui::Context, msg_id: &str) {
        let Some(m) = self.convs.values().flat_map(|c| c.iter()).find(|m| m.rec.id == msg_id) else { return };
        if !m.rec.outgoing {
            return;
        }
        self.composer.text = m.rec.text.clone();
        self.composer.editing = Some(msg_id.to_string());
        self.composer.attachment = None;
        self.composer.reply = None;
        self.composer.command_mode = false;
        self.focus_composer = true;
        // Put the cursor at the end of the text.
        let id = composer_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        let end = egui::text::CCursor::new(self.composer.text.chars().count());
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ctx, id);
    }

    pub(super) fn cancel_edit(&mut self) {
        if self.composer.editing.take().is_some() {
            self.composer.text.clear();
        }
    }

    /// Save the edited text (called by Send while editing).
    pub(super) fn finish_edit(&mut self) {
        let Some(msg_id) = self.composer.editing.clone() else { return };
        let new_text = self.composer.text.trim_end().trim_start_matches('\n').to_string();
        let Some(m) = self.convs.values().flat_map(|c| c.iter()).find(|m| m.rec.id == msg_id) else {
            self.cancel_edit();
            return;
        };
        let has_attachment = m.rec.kind != lancc::protocol::MsgKind::Text;
        if new_text.trim().is_empty() && !has_attachment {
            self.toast("A message can't be empty. Use Delete to remove it.", ToastKind::Info);
            return;
        }
        let peer_id = m.rec.peer_id.clone();
        if new_text == m.rec.text {
            self.cancel_edit();
            return;
        }
        let now = lancc::now_ms();
        let _ = self.store.edit_message(&msg_id, None, Some(true), &new_text, now);
        self.apply_text_in_ui(&msg_id, &new_text, now);
        let _ = self.store.add_pending_edit(&peer_id, &msg_id);
        let online = self.peer(&peer_id).is_some_and(|p| p.online());
        self.send_edit_notice(&peer_id, &msg_id);
        self.composer.editing = None;
        self.composer.text.clear();
        let name = self.peer(&peer_id).map(|p| p.name().to_string()).unwrap_or_else(|| "the other device".into());
        if online || self.opts.demo {
            self.toast(format!("Message edited here and on {name}."), ToastKind::Ok);
        } else {
            self.toast(format!("Message edited here. {name} gets the change as soon as it's back online."), ToastKind::Info);
        }
    }

    /// Show the new text of a message wherever it's displayed.
    fn apply_text_in_ui(&mut self, msg_id: &str, text: &str, at: i64) {
        for c in self.convs.values_mut() {
            if let Some(m) = c.iter_mut().find(|m| m.rec.id == msg_id) {
                m.rec.text = text.to_string();
                m.rec.edited_at = at;
                m.blocks = markdown::parse(text);
            }
        }
        for r in self.search_results.iter_mut().filter(|r| r.msg.id == msg_id) {
            r.msg.text = text.to_string();
            r.msg.edited_at = at;
            if let Some(pal) = self.search_pal {
                let q = self.search.trim().to_string();
                r.text = if r.msg.kind == MsgKind::File {
                    super::files::file_snippet(&r.msg)
                } else {
                    markdown::snippet(&r.msg.text, 220)
                };
                r.job = super::view::highlight_job(&r.text, &q, &pal);
            }
        }
    }

    /// Send (or queue) the "edited" notice with the message's current text.
    fn send_edit_notice(&mut self, peer_id: &str, msg_id: &str) {
        if self.opts.demo {
            let _ = self.store.remove_pending_edit(peer_id, msg_id);
            return;
        }
        if self.edit_jobs.values().any(|(p, m)| p == peer_id && m == msg_id) {
            return;
        }
        let Some(rec) = self.store.message(msg_id) else {
            let _ = self.store.remove_pending_edit(peer_id, msg_id);
            return;
        };
        let Some(addr) = self.peer(peer_id).and_then(|p| p.addr()) else { return };
        let Some(net) = &self.net else { return };
        let notice = WireMessage::edit_notice(msg_id, &rec.text);
        self.edit_jobs.insert(notice.msg_id.clone(), (peer_id.to_string(), msg_id.to_string()));
        net.node.send(SendTarget { device_id: peer_id.to_string(), addr }, notice, Arc::new(Vec::new()));
    }

    /// Retry edits for devices that are online again (called together with the delete retries).
    pub(super) fn retry_pending_edits(&mut self) {
        for (peer, msg) in self.store.pending_edits() {
            if self.peer(&peer).is_some_and(|p| p.online()) {
                self.send_edit_notice(&peer, &msg);
            }
        }
    }

    /// An edit notice we sent finished. Returns true if `notice_id` was one of ours.
    pub(super) fn edit_notice_done(&mut self, notice_id: &str, ok: bool) -> bool {
        let Some((peer, msg)) = self.edit_jobs.remove(notice_id) else { return false };
        if ok {
            let _ = self.store.remove_pending_edit(&peer, &msg);
        }
        true
    }

    /// The other device edited a message it sent us.
    pub(super) fn apply_edit_notice(&mut self, from_peer: &str, target_id: &str, text: &str) {
        let now = lancc::now_ms();
        // Only its own messages (incoming on this side), only in its own conversation.
        if self.store.edit_message(target_id, Some(from_peer), Some(false), text, now).unwrap_or(false) {
            self.apply_text_in_ui(target_id, text, now);
        }
    }
}
