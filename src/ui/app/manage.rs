//! Removing computers from the list and deleting messages for everyone.
//!
//! * Removing a computer forgets it (and its trusted key) and keeps it out of the
//!   list, even while it is still announcing itself on the network. It comes back
//!   only if it writes to you again or you add it by address.
//! * Deleting a message removes it (and its picture) from this device and sends an
//!   encrypted "delete" notice to the other device, which removes it there too. If the
//!   other device is offline, the notice is kept and sent when it is back online.

use super::*;
use crate::ui::theme::bold_family;
use egui::{Align, Color32, CornerRadius, Layout, RichText, vec2};
use lancc::protocol::WireMessage;
use lancc::transport::SendTarget;

/// How often undelivered delete notices are retried.
const DELETE_RETRY: Duration = Duration::from_secs(15);

impl App {
    /// Remove a computer from the list (after confirmation).
    pub(super) fn remove_peer_now(&mut self, id: &str, delete_history: bool) {
        let name = self.peer(id).map(|p| p.name().to_string()).unwrap_or_else(|| "The computer".into());
        let _ = self.store.remove_peer(id, delete_history);
        self.hidden.insert(id.to_string());
        if let Some(net) = &self.net {
            net.trust.lock().unwrap().remove(id);
        }
        self.peers.retain(|p| p.rec.device_id != id);
        self.multi_sel.remove(id);
        self.dismissed_banners.remove(id);
        if delete_history {
            self.convs.remove(id);
            self.search_results.retain(|h| h.msg.peer_id != id);
            self.group_log.iter_mut().for_each(|g| g.items.retain(|(p, _)| p != id));
            self.group_log.retain(|g| !g.items.is_empty());
        }
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        self.toast(
            format!("{name} was removed from the list. It comes back only if it writes to you or you add it by address."),
            ToastKind::Ok,
        );
    }

    /// Bring a removed computer back into the list.
    pub(super) fn unhide_peer(&mut self, id: &str) {
        if self.hidden.remove(id) {
            let _ = self.store.set_peer_hidden(id, false);
        }
    }

    /// Delete a message here and ask the other device to delete it too.
    pub(super) fn delete_message_everywhere(&mut self, msg_id: &str) {
        let peer_id = self
            .convs
            .values()
            .flat_map(|c| c.iter())
            .find(|m| m.rec.id == msg_id)
            .map(|m| m.rec.peer_id.clone())
            .or_else(|| self.store.message(msg_id).map(|m| m.peer_id));
        let Some(peer_id) = peer_id else { return };
        let _ = self.store.delete_message(msg_id, None);
        self.forget_message_in_ui(msg_id);
        if super::homebot::is_bot(&peer_id) {
            // The Home chat lives only on this device.
            self.toast("Message deleted.", ToastKind::Ok);
            return;
        }
        let _ = self.store.add_pending_delete(&peer_id, msg_id);
        let online = self.peer(&peer_id).is_some_and(|p| p.online());
        self.send_delete_notice(&peer_id, msg_id);
        let name = self.peer(&peer_id).map(|p| p.name().to_string()).unwrap_or_else(|| "the other device".into());
        if online || self.opts.demo {
            self.toast(format!("Message deleted here and on {name}."), ToastKind::Ok);
        } else {
            self.toast(
                format!("Message deleted here. It will be deleted on {name} as soon as it's back online."),
                ToastKind::Info,
            );
        }
    }

    /// Drop a message from everything currently shown.
    fn forget_message_in_ui(&mut self, msg_id: &str) {
        for c in self.convs.values_mut() {
            c.retain(|m| m.rec.id != msg_id);
        }
        self.search_results.retain(|h| h.msg.id != msg_id);
        self.send_progress.remove(msg_id);
        self.group_log.iter_mut().for_each(|g| g.items.retain(|(_, m)| m != msg_id));
        self.group_log.retain(|g| !g.items.is_empty());
        if self.composer.reply.as_ref().is_some_and(|(id, _)| id == msg_id) {
            self.composer.reply = None;
        }
        if self.confirm_delete.as_deref() == Some(msg_id) {
            self.confirm_delete = None;
        }
        if self.composer.editing.as_deref() == Some(msg_id) {
            self.composer.editing = None;
            self.composer.text.clear();
        }
    }

    /// Send (or queue) the "delete for everyone" notice.
    fn send_delete_notice(&mut self, peer_id: &str, msg_id: &str) {
        if self.opts.demo {
            let _ = self.store.remove_pending_delete(peer_id, msg_id);
            return;
        }
        if self.delete_jobs.values().any(|(p, m)| p == peer_id && m == msg_id) {
            return; // already on its way
        }
        let Some(addr) = self.peer(peer_id).and_then(|p| p.addr()) else { return };
        let Some(net) = &self.net else { return };
        let notice = WireMessage::delete_notice(msg_id);
        self.delete_jobs.insert(notice.msg_id.clone(), (peer_id.to_string(), msg_id.to_string()));
        net.node.send(SendTarget { device_id: peer_id.to_string(), addr }, notice, Arc::new(Vec::new()));
    }

    /// Retry delete notices for devices that are online again.
    pub(super) fn retry_pending_deletes(&mut self) {
        if self.delete_retry.elapsed() < DELETE_RETRY {
            return;
        }
        self.delete_retry = Instant::now();
        self.retry_pending_edits();
        for (peer, msg) in self.store.pending_deletes() {
            if self.peer(&peer).is_some_and(|p| p.online()) {
                self.send_delete_notice(&peer, &msg);
            }
        }
    }

    /// A delete notice we sent finished. Returns true if `notice_id` was one of ours.
    pub(super) fn delete_notice_done(&mut self, notice_id: &str, ok: bool) -> bool {
        let Some((peer, msg)) = self.delete_jobs.remove(notice_id) else { return false };
        if ok {
            let _ = self.store.remove_pending_delete(&peer, &msg);
        }
        true
    }

    /// The other device deleted a message for everyone: remove it here too.
    pub(super) fn apply_delete_notice(&mut self, from_peer: &str, target_id: &str) {
        // Only messages in the conversation with that device can be deleted by it.
        if self.store.delete_message(target_id, Some(from_peer)).unwrap_or(false) {
            self.forget_message_in_ui(target_id);
        }
    }

    pub(super) fn draw_confirm_remove(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some((pid, mut also_history)) = self.confirm_remove.clone() else { return };
        let name = self.peer(&pid).map(|p| p.name().to_string()).unwrap_or_else(|| "this computer".into());
        let width = (ctx.content_rect().width() - 56.0).clamp(200.0, 440.0);
        let (mut close, mut remove) = (false, false);
        let r = egui::Modal::new(Id::unique("remove-peer")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            ui.label(RichText::new(format!("Remove {name} from the list?")).family(bold_family()).size(18.0));
            ui.add(
                egui::Label::new(
                    RichText::new("It won't appear in your list any more, even while it's on the network. It comes back only if it sends you a message or you add it by address. Its security key is forgotten, so you'll be asked to verify it again.")
                        .color(pal.muted),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            ui.checkbox(&mut also_history, "Also delete our conversation from this device");
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Remove").color(Color32::WHITE).family(bold_family()))
                            .fill(pal.danger)
                            .corner_radius(CornerRadius::same(7))
                            .min_size(vec2(0.0, 32.0)),
                    )
                    .clicked()
                {
                    remove = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 32.0))).clicked() {
                    close = true;
                }
            });
        });
        if remove {
            self.confirm_remove = None;
            self.remove_peer_now(&pid, also_history);
        } else if close || r.should_close() {
            self.confirm_remove = None;
        } else {
            self.confirm_remove = Some((pid, also_history));
        }
    }

    pub(super) fn draw_confirm_delete(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some(mid) = self.confirm_delete.clone() else { return };
        let found = self.convs.values().flat_map(|c| c.iter()).find(|m| m.rec.id == mid).map(|m| {
            let snip = if m.rec.kind == lancc::protocol::MsgKind::File {
                super::files::file_snippet(&m.rec)
            } else if m.rec.kind == lancc::protocol::MsgKind::Image && m.rec.text.trim().is_empty() {
                "📷 Screenshot".to_string()
            } else {
                markdown::snippet(&m.rec.text, 90)
            };
            (m.rec.peer_id.clone(), snip)
        });
        let Some((peer_id, snippet)) = found else {
            self.confirm_delete = None;
            return;
        };
        let name = self.peer(&peer_id).map(|p| p.name().to_string()).unwrap_or_else(|| "the other device".into());
        let width = (ctx.content_rect().width() - 56.0).clamp(200.0, 440.0);
        let (mut close, mut delete) = (false, false);
        let r = egui::Modal::new(Id::unique("delete-message")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            let bot = super::homebot::is_bot(&peer_id);
            ui.label(RichText::new(if bot { "Delete this message?" } else { "Delete this message for everyone?" }).family(bold_family()).size(18.0));
            egui::Frame::new()
                .fill(pal.surface)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(width - 20.0);
                    ui.add(egui::Label::new(RichText::new(snippet).color(pal.muted)).truncate());
                });
            ui.add(
                egui::Label::new(if bot {
                    "It is removed from the history on this device. This can't be undone.".to_string()
                } else {
                    format!("It is removed completely from the history on this device and on {name}, including any picture. This can't be undone.")
                })
                .wrap(),
            );
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new(if bot { "Delete" } else { "Delete for everyone" }).color(Color32::WHITE).family(bold_family()))
                            .fill(pal.danger)
                            .corner_radius(CornerRadius::same(7))
                            .min_size(vec2(0.0, 32.0)),
                    )
                    .clicked()
                {
                    delete = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 32.0))).clicked() {
                    close = true;
                }
            });
        });
        if delete {
            self.confirm_delete = None;
            self.delete_message_everywhere(&mid);
        } else if close || r.should_close() {
            self.confirm_delete = None;
        }
    }
}
