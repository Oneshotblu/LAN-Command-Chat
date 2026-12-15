//! The conversation: header, banners, message bubbles, image previews and the composer.

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Align2, Color32, CornerRadius, FontId, Key, KeyboardShortcut, Layout, Modifiers, RichText, Sense, vec2};
use lancc::protocol::MsgKind;
use lancc::store::Status;

/// Width of the Send button and of the Command mode switch above it (PC), so they line up.
const SIDE_W: f32 = 150.0;
/// Smallest height of the Command mode box.
const CMD_MIN_H: f32 = 60.0;
/// Most message heights remembered; the memory is emptied when it fills up.
const ROW_HEIGHTS_MAX: usize = 5000;

/// What decides how tall a message row is, besides the width: when it changes the row is measured again.
type RowSig = (usize, Status, usize, bool, bool, i64);

/// Heights of the message rows as last drawn, so rows scrolled out of view can be skipped.
#[derive(Clone, Default)]
struct RowHeights {
    /// Width, dark theme, phone layout and pixels per point the heights were measured with.
    key: (u32, bool, bool, u32),
    rows: HashMap<String, (f32, RowSig)>,
}

impl App {
    pub(super) fn draw_conversation(&mut self, ui: &mut Ui, pal: &Palette, peer_id: &str, actions: &mut Vec<Action>) {
        self.ensure_conv(peer_id);
        let Some(peer) = self.peer(peer_id).cloned() else {
            self.active = None;
            return;
        };

        let (hl, cm) = if self.mobile { (4, 10) } else { (20, 16) };
        egui::Panel::top("conv-header")
            .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin { left: hl, right: 10, top: 8, bottom: 8 }))
            .show(ui, |ui| self.draw_header(ui, pal, &peer, actions));

        let names = vec![peer.name().to_string()];
        // Command mode in a side panel (or its own window), when chosen in Settings.
        self.draw_side_editor(ui, pal, actions, &names);
        egui::Panel::bottom("composer")
            .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin { left: cm, right: cm, top: 10, bottom: 10 }))
            .show(ui, |ui| self.draw_composer(ui, pal, actions, &names));

        if peer.mismatch.is_some() {
            let text = format!(
                "⚠  {}'s security key has changed. Messages with this PC are blocked until you confirm the new safety code.",
                peer.name()
            );
            if banner(ui, pal, pal.danger, &text, "Review", None) {
                actions.push(Action::Verify(peer_id.to_string()));
            }
        } else if !peer.rec.verified && !peer.key_for_code().is_empty() && !self.dismissed_banners.contains(peer_id) {
            let mut dismiss = false;
            let text = if self.mobile {
                "Not verified yet: compare the safety code.".to_string()
            } else {
                format!("Verify this connection: compare the safety code with the person at {}.", peer.name())
            };
            if banner(ui, pal, pal.warn, &text, "Compare code", Some(&mut dismiss)) {
                actions.push(Action::Verify(peer_id.to_string()));
            }
            if dismiss {
                self.dismissed_banners.insert(peer_id.to_string());
            }
        }

        self.draw_messages(ui, pal, &peer, actions);
    }

    /// Phone header: back arrow, name and status, screenshot reply and menu.
    fn draw_mobile_header(&self, ui: &mut Ui, pal: &Palette, peer: &Peer, actions: &mut Vec<Action>) {
        let peer_id = peer.rec.device_id.clone();
        let bot = super::homebot::is_bot(&peer_id);
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new("←").size(20.0)).frame(false).min_size(vec2(36.0, 40.0))).clicked() {
                actions.push(Action::Back);
            }
            let name_w = (ui.available_width() - 150.0).max(80.0);
            ui.allocate_ui_with_layout(vec2(name_w, 42.0), Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(peer.name()).family(bold_family()).size(16.5)).truncate());
                    if peer.mismatch.is_some() {
                        if widgets::pill(ui, "⚠", Color32::WHITE, pal.danger).interact(Sense::click()).clicked() {
                            actions.push(Action::Verify(peer_id.clone()));
                        }
                    } else if peer.rec.verified {
                        widgets::pill(ui, "🛡", pal.ok, pal.ok.gamma_multiply(0.15));
                    }
                });
                let status = match peer.status_word() {
                    Some(w) => w.to_string(),
                    None => format!("Offline · {}", widgets::relative(peer.rec.last_seen)),
                };
                ui.add(
                    egui::Label::new(RichText::new(format!("{status} · {}", peer.rec.ip)).size(12.0).color(peer.dot_color(pal)))
                        .truncate(),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more = ui.add(egui::Button::new(RichText::new("⋯").size(18.0)).frame(false).min_size(vec2(36.0, 40.0)));
                egui::Popup::menu(&more).show(|ui| {
                    ui.set_min_width(240.0);
                    if !bot && ui.add(egui::Button::new("Verify safety code…").min_size(vec2(0.0, 40.0))).clicked() {
                        actions.push(Action::Verify(peer_id.clone()));
                    }
                    if ui.add(egui::Button::new("Copy IP address").min_size(vec2(0.0, 40.0))).clicked() {
                        actions.push(Action::Copy(peer.rec.ip.clone(), "IP address"));
                    }
                    if ui.add(egui::Button::new(RichText::new("Clear conversation history…").color(pal.danger)).min_size(vec2(0.0, 40.0))).clicked() {
                        actions.push(Action::ClearHistory(peer_id.clone()));
                    }
                    if ui.add(egui::Button::new(RichText::new(if bot { "Turn off the home bot" } else { "Remove from list…" }).color(pal.danger)).min_size(vec2(0.0, 40.0))).clicked() {
                        actions.push(Action::RemovePeer(peer_id.clone()));
                    }
                });
                let last_incoming = self
                    .convs
                    .get(&peer_id)
                    .and_then(|c| c.iter().rev().find(|m| !m.rec.outgoing).map(|m| m.rec.id.clone()));
                if !bot
                    && ui
                    .add(
                        egui::Button::new(RichText::new("📷").size(18.0).color(pal.accent))
                            .fill(pal.accent_soft)
                            .corner_radius(CornerRadius::same(8))
                            .min_size(vec2(44.0, 40.0)),
                    )
                    .on_hover_text("Reply with Screenshot")
                    .clicked()
                {
                    actions.push(Action::ReplyWithScreenshot(last_incoming));
                }
                if !bot
                    && ui
                        .add(
                            egui::Button::new(RichText::new("🖥").size(18.0))
                                .fill(pal.surface)
                                .corner_radius(CornerRadius::same(8))
                                .min_size(vec2(44.0, 40.0)),
                        )
                        .on_hover_text("Remote: see and control this computer's screen")
                        .clicked()
                {
                    actions.push(Action::RemoteView(peer_id.clone()));
                }
                // Offline, but we know its network card: we can try to turn it on.
                if !bot
                    && !peer.online()
                    && !peer.rec.mac.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Wake").size(13.0))
                                .fill(pal.surface)
                                .corner_radius(CornerRadius::same(8))
                                .min_size(vec2(56.0, 40.0)),
                        )
                        .on_hover_text("Turn this PC on over the network. It must have Wake-on-LAN enabled in BIOS/Windows.")
                        .clicked()
                {
                    actions.push(Action::Wake(peer_id.clone()));
                }
            });
        });
    }

    fn draw_header(&self, ui: &mut Ui, pal: &Palette, peer: &Peer, actions: &mut Vec<Action>) {
        let peer_id = peer.rec.device_id.clone();
        let bot = super::homebot::is_bot(&peer_id);
        if self.mobile {
            self.draw_mobile_header(ui, pal, peer, actions);
            return;
        }
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(10), pal.accent_soft);
            let initial = peer.name().chars().next().unwrap_or('?').to_uppercase().to_string();
            ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, FontId::new(18.0, bold_family()), pal.accent);
            let dot_c = r.right_bottom() - vec2(3.0, 3.0);
            ui.painter().circle_filled(dot_c, 6.5, pal.panel);
            ui.painter().circle_filled(dot_c, 4.5, peer.dot_color(pal));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(peer.name()).family(bold_family()).size(16.5));
                    if peer.mismatch.is_some() {
                        if widgets::pill(ui, "⚠ Key changed", Color32::WHITE, pal.danger).interact(Sense::click()).clicked() {
                            actions.push(Action::Verify(peer_id.clone()));
                        }
                    } else if peer.rec.verified {
                        widgets::pill(ui, "🛡 Verified", pal.ok, pal.ok.gamma_multiply(0.15))
                            .on_hover_text("You compared the safety code with this PC");
                    } else if !peer.key_for_code().is_empty()
                        && widgets::pill(ui, "Not verified", pal.warn, pal.warn.gamma_multiply(0.15))
                            .interact(Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Compare the safety code to verify this PC")
                            .clicked()
                    {
                        actions.push(Action::Verify(peer_id.clone()));
                    }
                });
                let status = match peer.status_word() {
                    Some(w) => w.to_string(),
                    None => format!("Offline · last seen {}", widgets::relative(peer.rec.last_seen)),
                };
                ui.label(
                    RichText::new(format!("{} · {} · {}", status, peer.rec.ip, peer.rec.host)).size(12.5).color(pal.muted),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more = ui.add(egui::Button::new(RichText::new("⋯").size(18.0)).min_size(vec2(34.0, 32.0)));
                egui::Popup::menu(&more).show(|ui| {
                    ui.set_min_width(230.0);
                    if !bot && ui.button("Verify safety code…").clicked() {
                        actions.push(Action::Verify(peer_id.clone()));
                    }
                    if ui.button(if bot { "Copy address" } else { "Copy IP address" }).clicked() {
                        actions.push(Action::Copy(peer.rec.ip.clone(), "IP address"));
                    }
                    if ui.button("Search this conversation").clicked() {
                        actions.push(Action::FocusSearchThisConversation);
                    }
                    ui.separator();
                    if ui.button(RichText::new("Clear conversation history…").color(pal.danger)).clicked() {
                        actions.push(Action::ClearHistory(peer_id.clone()));
                    }
                    if ui.button(RichText::new(if bot { "Turn off the home bot" } else { "Remove from list…" }).color(pal.danger)).clicked() {
                        actions.push(Action::RemovePeer(peer_id.clone()));
                    }
                });
                let last_incoming = self
                    .convs
                    .get(&peer_id)
                    .and_then(|c| c.iter().rev().find(|m| !m.rec.outgoing).map(|m| m.rec.id.clone()));
                if !bot
                    && ui
                    .add(
                        egui::Button::new(RichText::new("📷  Reply with Screenshot").color(pal.accent).family(bold_family()))
                            .fill(pal.accent_soft)
                            .stroke(Stroke::new(1.0, pal.accent.gamma_multiply(0.6)))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(vec2(0.0, 32.0)),
                    )
                    .on_hover_text("Capture your screen and send it back (Ctrl+Shift+S)")
                    .clicked()
                {
                    actions.push(Action::ReplyWithScreenshot(last_incoming));
                }
                if !bot
                    && ui
                        .add(egui::Button::new(RichText::new("🖥  Remote").family(bold_family())).corner_radius(CornerRadius::same(8)).min_size(vec2(0.0, 32.0)))
                        .on_hover_text("See this PC's screen and use its mouse and keyboard (the person there must allow it, or use its master password)")
                        .clicked()
                {
                    actions.push(Action::RemoteView(peer_id.clone()));
                }
                // Offline, but we know its network card: we can try to turn it on.
                if !bot
                    && !peer.online()
                    && !peer.rec.mac.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("⏻  Wake").family(bold_family()))
                                .corner_radius(CornerRadius::same(8))
                                .min_size(vec2(0.0, 32.0)),
                        )
                        .on_hover_text("Turn this PC on over the network. It must have Wake-on-LAN enabled in BIOS/Windows.")
                        .clicked()
                {
                    actions.push(Action::Wake(peer_id.clone()));
                }
            });
        });
    }

    fn draw_messages(&mut self, ui: &mut Ui, pal: &Palette, peer: &Peer, actions: &mut Vec<Action>) {
        let peer_id = peer.rec.device_id.clone();
        let scroll_to = self.scroll_to.clone();
        let mut scrolled = false;
        let highlight =
            self.highlight.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_millis(2500)).map(|(id, _)| id.clone());
        if highlight.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        let limit = *self.conv_limit.get(&peer_id).unwrap_or(&CONVERSATION_LIMIT);
        let msgs = self.convs.get(&peer_id);
        let ctx = ui.ctx().clone();
        let heights_id = Id::unique("message-row-heights");
        let mut heights: RowHeights = ctx.data_mut(|d| d.remove_temp(heights_id)).unwrap_or_default();
        egui::ScrollArea::vertical()
            .id_salt(("messages", &peer_id))
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(14.0);
                let Some(msgs) = msgs else { return };
                // Nothing further back to load, or the ceiling has been reached.
                if msgs.len() >= limit && limit < LOAD_MORE_LIMIT {
                    ui.vertical_centered(|ui| {
                        if ui.link("Load earlier messages").clicked() {
                            actions.push(Action::LoadMore(peer_id.clone()));
                        }
                    });
                }
                if msgs.is_empty() && super::homebot::is_bot(&peer_id) {
                    self.draw_bot_intro(ui, pal);
                } else if msgs.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(format!("Start a conversation with {}", peer.name())).size(16.0).family(bold_family()),
                        );
                        ui.add_space(4.0);
                        let tip = if self.mobile {
                            "Type a message or tap Paste. Turn on </> to send it as a command with a Copy Command button."
                        } else {
                            "Type a message or paste a command below. Turn on Command mode (or press Ctrl+Enter) to send it as a block with a Copy Command button."
                        };
                        ui.label(RichText::new(tip).color(pal.muted));
                    });
                }
                let maxw = if self.mobile {
                    (ui.available_width() - 40.0).max(200.0)
                } else {
                    (ui.available_width() * 0.78).clamp(260.0, 820.0)
                };
                let key = (ui.available_width().to_bits(), pal.dark, self.mobile, ctx.pixels_per_point().to_bits());
                if heights.key != key || heights.rows.len() > ROW_HEIGHTS_MAX {
                    heights.rows.clear();
                    heights.key = key;
                }
                let clip = ui.clip_rect();
                let spacing = ui.spacing().item_spacing.y;
                let mut last_day = -1;
                for m in msgs {
                    let day = widgets::day_key(m.rec.ts);
                    if day != last_day {
                        last_day = day;
                        day_separator(ui, pal, &widgets::day_label(m.rec.ts));
                    }
                    let hl = highlight.as_deref() == Some(&m.rec.id);
                    let is_target = scroll_to.as_deref() == Some(&m.rec.id);
                    let sig: RowSig = (
                        m.rec.text.len(),
                        m.rec.status,
                        m.rec.error.len(),
                        m.rec.image_file.is_some(),
                        self.send_progress.contains_key(&m.rec.id),
                        m.rec.edited_at,
                    );
                    let top = ui.cursor().min.y;
                    // A row already measured and scrolled out of view only gets its empty space.
                    if !is_target
                        && let Some(&(h, s)) = heights.rows.get(&m.rec.id)
                        && s == sig
                        && (top + h < clip.top() || top > clip.bottom())
                    {
                        ui.allocate_space(vec2(0.0, (h - spacing).max(0.0)));
                        continue;
                    }
                    let rect = self.draw_bubble(ui, pal, peer, m, maxw, hl, actions);
                    heights.rows.insert(m.rec.id.clone(), (ui.cursor().min.y - top, sig));
                    if is_target {
                        ui.scroll_to_rect(rect, Some(Align::Center));
                        scrolled = true;
                    }
                }
                for (dev, got, total, is_file) in self.incoming_progress.values() {
                    if dev != &peer_id {
                        continue;
                    }
                    let label = if *is_file { "📄 Receiving file…" } else { "📷 Receiving screenshot…" };
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        egui::Frame::new()
                            .fill(pal.surface)
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(300.0);
                                ui.label(RichText::new(label).color(pal.text));
                                let f = if *total > 0 { *got as f32 / *total as f32 } else { 0.0 };
                                ui.add(
                                    egui::ProgressBar::new(f).desired_height(10.0).fill(pal.accent).text(
                                        RichText::new(format!("{}% of {}", (f * 100.0) as u32, widgets::size_label(*total))).size(11.0),
                                    ),
                                );
                            });
                    });
                }
                if super::homebot::is_bot(&peer_id) && self.bot_busy > 0 {
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        egui::Frame::new()
                            .fill(pal.surface)
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new().size(14.0).color(pal.accent));
                                    ui.label(RichText::new("Home Assistant is working on it…").color(pal.muted));
                                });
                            });
                    });
                }
                ui.add_space(16.0);
            });
        ctx.data_mut(|d| d.insert_temp(heights_id, heights));
        if scrolled {
            self.scroll_to = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bubble(
        &self,
        ui: &mut Ui,
        pal: &Palette,
        peer: &Peer,
        m: &UiMsg,
        maxw: f32,
        highlight: bool,
        actions: &mut Vec<Action>,
    ) -> Rect {
        let ctx = ui.ctx().clone();
        let outgoing = m.rec.outgoing;
        let pad = 12.0;
        let is_image = m.rec.kind == MsgKind::Image;
        let inner_max = maxw - 2.0 * pad;
        let mut content_w = if widgets::has_code(&m.blocks) { inner_max } else { measure_blocks(&ctx, pal, &m.blocks, inner_max) };
        if let Some(s) = &m.rec.reply_snippet {
            let w = ctx.fonts_mut(|f| f.layout_no_wrap(format!("↩ {s}"), FontId::proportional(12.5), pal.muted).size().x) + 24.0;
            content_w = content_w.max(w.min(inner_max));
        }
        if is_image {
            let (iw, ih) = (m.rec.image_w.max(1) as f32, m.rec.image_h.max(1) as f32);
            let w = (iw * (420.0 / ih).min(1.0)).min(inner_max).max(300.0);
            content_w = content_w.max(w).min(inner_max);
        }
        if m.rec.kind == MsgKind::File {
            content_w = content_w.max(340.0).min(inner_max);
        }
        content_w = content_w.max(70.0);
        let bubble_w = content_w + 2.0 * pad;
        let row_w = ui.available_width();
        let left = if outgoing { (row_w - bubble_w - 18.0).max(0.0) } else { 18.0 };
        let fill = if outgoing { pal.outgoing } else { pal.surface };
        let stroke = if highlight {
            Stroke::new(2.0, pal.accent)
        } else if !outgoing && !pal.dark {
            Stroke::new(1.0, pal.border)
        } else {
            Stroke::NONE
        };
        let row = ui.horizontal(|ui| {
            ui.add_space(left);
            ui.vertical(|ui| {
                ui.set_width(bubble_w);
                ui.spacing_mut().item_spacing.y = 3.0;
                let corner = if outgoing {
                    CornerRadius { nw: 14, ne: 14, sw: 14, se: 4 }
                } else {
                    CornerRadius { nw: 14, ne: 14, sw: 4, se: 14 }
                };
                egui::Frame::new()
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(corner)
                    .inner_margin(Margin::same(pad as i8))
                    .show(ui, |ui| {
                        ui.set_width(content_w);
                        ui.spacing_mut().item_spacing.y = 5.0;
                        if let Some(s) = &m.rec.reply_snippet {
                            egui::Frame::new()
                                .fill(if pal.dark { Color32::from_black_alpha(70) } else { Color32::from_black_alpha(12) })
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin { left: 10, right: 8, top: 4, bottom: 4 })
                                .show(ui, |ui| {
                                    ui.set_width(content_w - 18.0);
                                    let r = ui.max_rect();
                                    ui.painter().vline(r.left() - 6.0, r.y_range(), Stroke::new(2.5, pal.accent));
                                    ui.label(RichText::new(format!("↩ {s}")).size(12.5).color(pal.muted));
                                });
                        }
                        if is_image {
                            self.draw_image_preview(ui, pal, m, content_w, actions);
                        }
                        if m.rec.kind == MsgKind::File {
                            self.draw_file_card(ui, pal, m, content_w, actions);
                        }
                        if !m.blocks.is_empty() {
                            let mut copied = self.copied.borrow_mut();
                            // Received commands on the PC also get "⚡ Run as admin" (PowerShell).
                            let run_button =
                                cfg!(windows) && !self.mobile && !outgoing && !super::homebot::is_bot(&m.rec.peer_id);
                            if let Some(widgets::CodeAction::RunAdmin(cmd)) = widgets::markdown(
                                ui,
                                pal,
                                &m.blocks,
                                Id::unique(("md", &m.rec.id)),
                                &mut copied,
                                content_w,
                                pal.text,
                                run_button,
                            ) {
                                actions.push(Action::RunAdmin(cmd, m.rec.peer_id.clone()));
                            }
                        }
                    });
                let layout = if outgoing { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
                ui.allocate_ui_with_layout(vec2(bubble_w, 20.0), layout, |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    self.meta_line(ui, pal, peer, m);
                });
            });
        });
        let rect = row.response.rect;
        // Right-click on the message: Copy / Reply / Edit / Delete.
        if ui.input(|i| i.pointer.secondary_clicked())
            && ui.rect_contains_pointer(rect)
            && let Some(p) = ui.input(|i| i.pointer.interact_pos())
        {
            actions.push(Action::MessageMenu(m.rec.id.clone(), p));
        }
        // The actions under the message are always shown (bigger on phones).
        let tools_layout = if outgoing { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) }.with_main_wrap(true);
        let tools_h = if self.mobile { 40.0 } else { 22.0 };
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            ui.allocate_ui_with_layout(vec2((row_w - 36.0).max(100.0), tools_h), tools_layout, |ui| {
                self.tools_row(ui, pal, m, actions);
            });
        });
        let _ = &ctx;
        if m.rec.status == Status::Failed && !m.rec.error.is_empty() && outgoing {
            ui.horizontal(|ui| {
                ui.add_space(left);
                ui.vertical(|ui| {
                    ui.set_width(bubble_w);
                    ui.add(egui::Label::new(RichText::new(&m.rec.error).size(12.0).color(pal.danger)).wrap());
                });
            });
        }
        ui.add_space(8.0);
        rect
    }

    fn meta_line(&self, ui: &mut Ui, pal: &Palette, peer: &Peer, m: &UiMsg) {
        let time = widgets::clock(m.rec.ts);
        let small = |t: String, c: Color32| RichText::new(t).size(11.5).color(c);
        if m.rec.outgoing {
            match m.rec.status {
                Status::Sending => {
                    let t = match self.send_progress.get(&m.rec.id) {
                        Some((s, t)) if *t > 0 => format!("Sending {}%", s * 100 / t),
                        _ => "◷ Sending…".to_string(),
                    };
                    ui.label(small(t, pal.muted));
                }
                Status::Delivered => {
                    ui.label(small("✔✔ Delivered".into(), pal.ok));
                }
                Status::Failed => {
                    ui.label(small("⚠ Not delivered".into(), pal.danger));
                }
                Status::Received => {}
            }
            ui.label(small(time, pal.muted));
            if m.rec.edited_at > 0 {
                ui.label(small("edited ·".into(), pal.muted)).on_hover_text(format!("Edited at {}", widgets::clock(m.rec.edited_at)));
            }
            if m.rec.group_id.is_some() {
                ui.label(small("· sent to several".into(), pal.muted));
            }
        } else {
            if !self.mobile {
                ui.label(RichText::new(peer.name()).size(11.5).color(pal.muted).family(bold_family()));
            }
            ui.label(small(time, pal.muted));
            if m.rec.edited_at > 0 {
                ui.label(small("· edited".into(), pal.muted)).on_hover_text(format!("Edited at {}", widgets::clock(m.rec.edited_at)));
            }
        }
    }

    /// The actions under a message: always visible; big touch buttons on phones,
    /// compact text buttons on the PC.
    fn tools_row(&self, ui: &mut Ui, pal: &Palette, m: &UiMsg, actions: &mut Vec<Action>) {
        let id = m.rec.id.clone();
        // (label on PC, label on phone, tooltip, colour, action)
        let mut tools: Vec<(&str, &str, &str, Color32, Action)> = Vec::new();
        if m.rec.outgoing && m.rec.status == Status::Failed {
            tools.push(("⟳ Retry", "⟳ Retry", "Send it again", pal.accent, Action::Retry(id.clone())));
        }
        if !m.rec.text.trim().is_empty() {
            tools.push(("📋 Copy", "📋 Copy", "Copy the whole message", pal.accent, Action::Copy(m.rec.text.clone(), "Message")));
        }
        if super::homebot::is_bot(&m.rec.peer_id) {
            // Home chat: commands can be copied, sent again or deleted (only here).
            if m.rec.outgoing && m.rec.status != Status::Failed {
                tools.push(("⟳ Again", "⟳ Again", "Send this command again", pal.accent, Action::BotSay(m.rec.text.clone())));
            }
        } else if m.rec.outgoing {
            tools.push(("✏ Edit", "✏ Edit", "Change this message (also on the other device)", pal.accent, Action::EditMessage(id.clone())));
        } else {
            tools.push(("↩ Reply", "↩ Reply", "Reply to this message", pal.accent, Action::Reply(id.clone())));
            tools.push((
                "📷 Reply with screenshot",
                "📷 Reply",
                "Reply with a screenshot",
                pal.accent,
                Action::ReplyWithScreenshot(Some(id.clone())),
            ));
        }
        tools.push(("🗑 Delete", "🗑 Delete", "Delete this message here and on the other device", pal.danger, Action::DeleteMessage(id)));
        if m.rec.outgoing {
            tools.reverse(); // right-to-left row: keep the same reading order
        }
        ui.spacing_mut().item_spacing.x = if self.mobile { 6.0 } else { 14.0 };
        for (pc, phone, tip, color, action) in tools {
            let resp = if self.mobile {
                ui.add(
                    egui::Button::new(RichText::new(phone).size(15.0).color(color))
                        .fill(pal.surface)
                        .stroke(Stroke::new(1.0, pal.border))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(vec2(52.0, 38.0)),
                )
            } else {
                ui.add(egui::Button::new(RichText::new(pc).size(13.0).color(color)).frame(false).min_size(vec2(0.0, 22.0)))
                    .on_hover_text(tip)
            };
            if resp.clicked() {
                actions.push(action);
            }
        }
    }

    fn draw_image_preview(&self, ui: &mut Ui, pal: &Palette, m: &UiMsg, width: f32, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let Some(file) = &m.rec.image_file else {
            ui.label(RichText::new("📷 Image not available").color(pal.muted));
            return;
        };
        let (iw, ih) = (m.rec.image_w.max(1) as f32, m.rec.image_h.max(1) as f32);
        let scale = (width / iw).min(420.0 / ih).min(1.0);
        let size = vec2((iw * scale).max(40.0), (ih * scale).max(30.0));
        // The messages are drawn whole even where they are scrolled off: pictures nobody can see
        // are not decoded, or they would keep the small texture cache churning.
        let visible = ui.is_rect_visible(Rect::from_min_size(ui.cursor().min, size));
        match if visible { self.texture(&ctx, file, THUMB_MAX) } else { None } {
            Some(Ok(t)) => {
                let r = ui
                    .add(
                        egui::Image::from_texture(egui::load::SizedTexture::from_handle(&t))
                            .fit_to_exact_size(size)
                            .corner_radius(CornerRadius::same(8))
                            .sense(Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::ZoomIn)
                    .on_hover_text("Open full size");
                if r.clicked() {
                    actions.push(Action::OpenViewer(file.clone()));
                }
            }
            Some(Err(())) => {
                let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect_filled(r, 8.0, pal.surface_hover);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, "Image missing from history", FontId::proportional(13.0), pal.muted);
            }
            None if visible => {
                let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect_filled(r, 8.0, pal.surface_hover);
                ui.put(Rect::from_center_size(r.center(), vec2(24.0, 24.0)), egui::Spinner::new().color(pal.accent));
            }
            None => {
                // Off screen: a plain block, no spinner asking for frames nobody sees.
                let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect_filled(r, 8.0, pal.surface_hover);
            }
        }
        if let Some((s, t)) = self.send_progress.get(&m.rec.id) {
            let f = if *t > 0 { *s as f32 / *t as f32 } else { 0.0 };
            ui.add(
                egui::ProgressBar::new(f).desired_width(width).desired_height(10.0).fill(pal.accent).text(
                    RichText::new(format!("Sending {}% of {}", (f * 100.0) as u32, widgets::size_label(*t))).size(11.0),
                ),
            );
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let btn = |ui: &mut Ui, t: &str| ui.add(egui::Button::new(RichText::new(t).size(12.5)).min_size(vec2(0.0, 26.0)));
            if btn(ui, "⛶ Open").on_hover_text("Open full size").clicked() {
                actions.push(Action::OpenViewer(file.clone()));
            }
            if !cfg!(target_os = "android") && btn(ui, "📋 Copy").on_hover_text("Copy the image to the clipboard").clicked() {
                actions.push(Action::CopyImage(file.clone()));
            }
            if btn(ui, "💾 Save").on_hover_text("Save the image as a file").clicked() {
                actions.push(Action::SaveImage(file.clone()));
            }
            ui.label(
                RichText::new(format!("{}×{} · {}", m.rec.image_w, m.rec.image_h, widgets::size_label(m.rec.image_bytes)))
                    .size(11.5)
                    .color(pal.muted),
            );
        });
    }

    pub(super) fn draw_composer(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>, targets: &[String]) {
        let ctx = ui.ctx().clone();
        let r = ui.max_rect();
        ui.painter().hline(r.x_range(), r.top() - 10.0, Stroke::new(1.0, pal.border));
        let bot_chat = !self.multi && self.active.as_deref().is_some_and(super::homebot::is_bot);
        let cmd_max_h = (ctx.content_rect().height() * 0.6).max(CMD_MIN_H);
        if self.side_editor_active() {
            self.draw_side_editor_bar(ui, pal);
            return;
        }

        // Command mode: drag the top edge to make the box taller (more lines of code) or
        // shorter. The height is remembered (also after switching mode or restarting).
        if self.composer.command_mode && !bot_chat {
            let (grip, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::drag());
            let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text("Drag to show more or fewer lines");
            let active = resp.hovered() || resp.dragged();
            ui.painter().rect_filled(
                Rect::from_center_size(grip.center(), vec2(44.0, 4.0)),
                CornerRadius::same(2),
                if active { pal.accent } else { pal.border },
            );
            if resp.dragged() {
                let h = self.settings.cmd_box_height.clamp(CMD_MIN_H, cmd_max_h) - resp.drag_delta().y;
                self.settings.cmd_box_height = h.clamp(CMD_MIN_H, cmd_max_h);
            }
            if resp.drag_stopped() {
                let _ = self.store.save_settings(&self.settings);
            }
        }

        if self.composer.editing.is_some() {
            egui::Frame::new()
                .fill(pal.accent_soft)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("✏ Editing your message").size(13.0).color(pal.accent).family(bold_family()));
                        if !self.mobile {
                            ui.label(RichText::new("Enter saves · Esc cancels").size(12.0).color(pal.muted));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let size = if self.mobile { vec2(80.0, 34.0) } else { vec2(0.0, 24.0) };
                            if ui.add(egui::Button::new("Cancel").min_size(size)).clicked() {
                                actions.push(Action::CancelEdit);
                            }
                        });
                    });
                });
        }
        if let Some((_, snip)) = &self.composer.reply {
            ui.horizontal(|ui| {
                ui.label(RichText::new("↩ Replying to:").size(12.5).color(pal.accent));
                ui.label(RichText::new(snip).size(12.5).color(pal.muted));
                if ui.add(egui::Button::new("✕").frame(false)).on_hover_text("Cancel reply").clicked() {
                    actions.push(Action::ClearReply);
                }
            });
        }
        if let Some(att) = &self.composer.attachment {
            self.draw_attachment(ui, pal, att, actions);
        }

        // Toolbar (the Home chat shows quick commands instead)
        if bot_chat {
            self.draw_bot_bar(ui, pal, actions);
        } else if self.mobile {
            self.draw_mobile_toolbar(ui, pal, actions);
        } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let tb = |ui: &mut Ui, label: RichText, tip: &str| {
                ui.add(egui::Button::new(label).frame(false).min_size(vec2(30.0, 28.0))).on_hover_text(tip).clicked()
            };
            if self.composer.command_mode {
                // Code formatting, and characters the Italian keyboard doesn't have (or hides behind AltGr).
                Self::command_tools(ui, actions);
            } else {
                if tb(ui, RichText::new("B").family(bold_family()), "Bold") {
                    actions.push(Action::Format("**", "**"));
                }
                if tb(ui, RichText::new("I").italics(), "Italic") {
                    actions.push(Action::Format("*", "*"));
                }
                if tb(ui, RichText::new("• List"), "Bulleted list") {
                    actions.push(Action::Format("- ", ""));
                }
                if tb(ui, RichText::new("1. List"), "Numbered list") {
                    actions.push(Action::Format("1. ", ""));
                }
            }
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            if tb(ui, RichText::new("📎 File…"), "Send any file: pictures, APK, EXE, ZIP, PDF… (or drag it into the window)") {
                actions.push(Action::PickFile);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let on = self.composer.command_mode;
                let b = egui::Button::new(
                    RichText::new("</>  Command mode").size(13.0).monospace().color(if on { pal.on_accent } else { pal.muted }),
                )
                .fill(if on { pal.accent } else { Color32::TRANSPARENT })
                .stroke(Stroke::new(1.0, if on { pal.accent } else { pal.border }))
                .corner_radius(CornerRadius::same(17))
                .min_size(vec2(SIDE_W, super::view::TOP_H));
                if ui.add(b).on_hover_text("Send the whole message as a command block with a Copy Command button. Enter adds a line; click Send to send.").clicked() {
                    self.composer.command_mode = !on;
                    self.focus_composer = true;
                }
            });
        });
        }

        // Message mode: Enter sends, Shift+Enter adds a line, Ctrl+Enter sends as a command.
        // Command mode: Enter only adds a line (keeping the indentation, like a code editor) and
        // only the Send button sends. (On phones Enter always adds a line.)
        let focused = ctx.memory(|m| m.has_focus(composer_id()));
        if focused
            && self.composer.command_mode
            && !bot_chat
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
        {
            actions.push(Action::ComposerEdit(super::textmenu::EditOp::NewLine));
        }
        if focused && !self.mobile && !(self.composer.command_mode && !bot_chat) && !ctx.input(|i| i.modifiers.shift) {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                actions.push(Action::Send { command: true });
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                actions.push(Action::Send { command: false });
            }
        }

        let hint = if bot_chat {
            "Write a command for your home — e.g. turn on the kitchen light…".to_string()
        } else if targets.len() > 1 {
            format!("Message {} computers…", targets.len())
        } else if self.mobile && !targets.is_empty() {
            if self.composer.command_mode { "Command…".to_string() } else { "Message…".to_string() }
        } else if let Some(t) = targets.first() {
            if self.composer.command_mode {
                format!("Paste or type a command for {t}…")
            } else {
                format!("Message {t} — type, paste a command or a screenshot…")
            }
        } else {
            "Tick computers on the left first…".to_string()
        };
        let font = if self.composer.command_mode { egui::TextStyle::Monospace } else { egui::TextStyle::Body };
        let input_bg = if pal.dark { Color32::from_rgb(0x0f, 0x13, 0x18) } else { Color32::from_rgb(0xf8, 0xf9, 0xfb) };
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let send_w = if self.mobile { 52.0 } else { SIDE_W };
            // The field's frame adds 2×4 margin + 2×1 border; then the gap, then Send at the right edge.
            let w = ui.available_width() - send_w - ui.spacing().item_spacing.x - 10.0;
            let return_key = if self.mobile {
                KeyboardShortcut::new(Modifiers::NONE, Key::Enter)
            } else {
                KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)
            };
            let command_mode = self.composer.command_mode && !bot_chat;
            let cmd_h = self.settings.cmd_box_height.clamp(CMD_MIN_H, cmd_max_h);
            let has_text = !self.composer.text.is_empty();
            let dark = pal.dark;
            // Command mode: colours like a code editor (Notepad++), spacing and tabs kept as typed.
            let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
                let mut job = widgets::highlight_job(buf.as_str(), None, dark, 14.0);
                job.wrap.max_width = wrap_width;
                ui.ctx().fonts_mut(|f| f.layout_job(job))
            };
            let mut menu_actions: Vec<Action> = Vec::new();
            let field = egui::Frame::new()
                .fill(input_bg)
                .stroke(Stroke::new(1.0, if focused { pal.accent.gamma_multiply(0.8) } else { pal.border }))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(4, 2))
                .show(ui, |ui| {
                    ui.set_width(w);
                    // (In Command mode min_scrolled_height makes the box exactly the chosen height.)
                    let box_h = if command_mode { cmd_h } else { 190.0 };
                    egui::ScrollArea::vertical().id_salt("composer-scroll").max_height(box_h).min_scrolled_height(if command_mode { box_h } else { 64.0 }).show(ui, |ui| {
                        let mut te = egui::TextEdit::multiline(&mut self.composer.text)
                            .id(composer_id())
                            .hint_text(hint)
                            .font(font)
                            .desired_rows(2)
                            .desired_width(w - 10.0)
                            .frame(egui::Frame::NONE)
                            .margin(Margin::symmetric(8, 6))
                            .lock_focus(true)
                            .return_key(return_key);
                        if command_mode {
                            // The box is as many lines tall as fit in the height chosen by dragging.
                            let line_h = ui.text_style_height(&egui::TextStyle::Monospace).max(1.0);
                            let rows = (((cmd_h - 12.0) / line_h).floor() as usize).max(2);
                            te = te.layouter(&mut layouter).desired_rows(rows);
                        }
                        // A right-click must not lose the selection (egui moves the cursor on any
                        // press), or Cut / Copy in the menu would have nothing to work on.
                        let before = egui::TextEdit::load_state(ui.ctx(), composer_id()).and_then(|s| s.cursor.char_range());
                        let r = ui.add(te);
                        if r.hovered()
                            && ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary))
                            && let Some(sel) = before.filter(|s| s.primary.index != s.secondary.index)
                            && let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), composer_id())
                        {
                            st.cursor.set_char_range(Some(sel));
                            st.store(ui.ctx(), composer_id());
                        }
                        // Right-click: Cut / Copy / Paste / Select all.
                        r.context_menu(|ui| App::composer_menu(ui, &mut menu_actions, has_text));
                    });
                })
                .response;
            actions.extend(menu_actions);
            let editing = self.composer.editing.is_some();
            let label = if editing {
                if self.mobile { "✓".to_string() } else { "Save  ✓".to_string() }
            } else if self.mobile {
                "➤".to_string()
            } else if targets.len() > 1 {
                format!("Send to {}", targets.len())
            } else {
                "Send  ➤".to_string()
            };
            let enabled = !targets.is_empty();
            let tip = if command_mode { "Send the command" } else { "Send (Enter)" };
            // Neutral like the other buttons; the accent colour only under the mouse.
            if super::cmdeditor::send_button(ui, pal, &label, vec2(send_w, field.rect.height()), enabled, tip) {
                actions.push(Action::Send { command: false });
            }
        });
        if !self.mobile && !bot_chat {
            let help = if self.composer.command_mode {
                "Command mode: Enter new line (keeps the indentation) · Tab / Shift+Tab indent · click Send to send · right-click for Copy / Paste"
            } else {
                "Enter send · Shift+Enter new line · Ctrl+Enter send as command · Ctrl+V paste screenshot · drag images or files here"
            };
            ui.label(RichText::new(help).size(11.5).color(pal.muted));
        }
    }

    /// Phone toolbar: formatting on the left, then paste, pictures and Command mode.
    /// Phone: the tools above the message box, in two rows spread over the whole width, the same
    /// in both modes. Top: formatting (message mode) or code characters (Command mode); bottom,
    /// always in the same places: Paste, File and the mode switch.
    fn draw_mobile_toolbar(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        const GAP: f32 = 4.0;
        let full = ui.available_width();
        let cell = |n: usize| ((full - GAP * (n as f32 - 1.0)) / n as f32).floor().max(24.0);
        let on = self.composer.command_mode;
        let tools: Vec<(RichText, Action)> = if on {
            let mut v = vec![
                (RichText::new("`c`").monospace(), Action::Format("`", "`")),
                (RichText::new("```").monospace(), Action::Format("```\n", "\n```")),
            ];
            for (label, before, after) in [("{ }", "{", "}"), ("[ ]", "[", "]"), ("~", "~", ""), ("`", "`", ""), ("|", "|", ""), ("\\", "\\", "")] {
                v.push((RichText::new(label).monospace(), Action::Format(before, after)));
            }
            v.push((RichText::new("⇥"), Action::ComposerEdit(super::textmenu::EditOp::Indent)));
            v
        } else {
            vec![
                (RichText::new("B").family(bold_family()), Action::Format("**", "**")),
                (RichText::new("I").italics(), Action::Format("*", "*")),
                (RichText::new("• List"), Action::Format("- ", "")),
                (RichText::new("1. List"), Action::Format("1. ", "")),
            ]
        };
        let w = cell(tools.len());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for (label, action) in tools {
                if ui.add_sized([w, 36.0], egui::Button::new(label.size(15.0)).frame(false)).clicked() {
                    actions.push(action);
                }
            }
        });
        ui.add_space(2.0);
        let w = cell(3);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let framed = |text: &str| {
                egui::Button::new(RichText::new(text).size(14.0).color(pal.text))
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
            };
            if ui.add_sized([w, 36.0], framed("📋 Paste")).clicked() {
                actions.push(Action::PasteText);
            }
            if ui.add_sized([w, 36.0], framed("📎 File")).clicked() {
                actions.push(Action::PickFile);
            }
            let mode = egui::Button::new(RichText::new("</> Command").size(14.0).monospace().color(if on { pal.on_accent } else { pal.muted }))
                .fill(if on { pal.accent } else { pal.surface })
                .stroke(Stroke::new(1.0, if on { pal.accent } else { pal.border }))
                .corner_radius(CornerRadius::same(8));
            if ui.add_sized([w, 36.0], mode).clicked() {
                self.composer.command_mode = !on;
            }
        });
    }

    fn draw_attachment(&self, ui: &mut Ui, pal: &Palette, att: &Attachment, actions: &mut Vec<Action>) {
        egui::Frame::new()
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some((_, name, size)) = &att.file {
                        ui.label(RichText::new(super::files::file_icon(name)).size(26.0));
                        ui.vertical(|ui| {
                            ui.label(RichText::new(name).family(bold_family()).size(13.0));
                            ui.label(
                                RichText::new(format!("{} · file, sent as is — add a note if you like", widgets::size_label(*size)))
                                    .size(12.0)
                                    .color(pal.muted),
                            );
                        });
                        if ui.add(egui::Button::new("✕").frame(false)).on_hover_text("Remove file").clicked() {
                            actions.push(Action::ClearAttachment);
                        }
                        return;
                    }
                    match &att.thumb {
                        Some(t) => {
                            let s = t.size_vec2();
                            let k = (56.0 / s.y).min(100.0 / s.x);
                            ui.add(
                                egui::Image::from_texture(egui::load::SizedTexture::from_handle(t))
                                    .fit_to_exact_size(s * k)
                                    .corner_radius(CornerRadius::same(4)),
                            );
                        }
                        None => {
                            ui.add(egui::Spinner::new().color(pal.accent));
                        }
                    }
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&att.label).family(bold_family()).size(13.0));
                        let info = if let Some(e) = &att.error {
                            RichText::new(format!("Couldn't prepare the image: {e}")).color(pal.danger)
                        } else if let Some(p) = &att.prepared {
                            RichText::new(format!(
                                "{}×{} · {} · ready to send — add a caption if you like",
                                p.width,
                                p.height,
                                widgets::size_label(p.bytes.len() as u64)
                            ))
                            .color(pal.muted)
                        } else {
                            RichText::new("Compressing…").color(pal.muted)
                        };
                        ui.label(info.size(12.0));
                    });
                    if ui.add(egui::Button::new("✕").frame(false)).on_hover_text("Remove image").clicked() {
                        actions.push(Action::ClearAttachment);
                    }
                });
            });
    }
}

/// Width the text blocks need (so short messages get narrow bubbles).
fn measure_blocks(ctx: &egui::Context, pal: &Palette, blocks: &[Block], max_w: f32) -> f32 {
    let mut w: f32 = 0.0;
    for b in blocks {
        let (runs, size, bold, extra) = match b {
            Block::Paragraph(r) => (r, 14.5, false, 0.0),
            Block::Heading(l, r) => (r, if *l == 1 { 19.0 } else if *l == 2 { 17.0 } else { 15.5 }, true, 0.0),
            Block::Bullet { content, indent } => (content, 14.5, false, 26.0 + *indent as f32 * 16.0),
            Block::Numbered { content, indent, .. } => (content, 14.5, false, 32.0 + *indent as f32 * 16.0),
            Block::Quote(r) => (r, 14.5, false, 14.0),
            Block::Code { .. } => return max_w,
            Block::Gap => continue,
        };
        let mut job = widgets::inline_job(runs, pal, size, pal.text, bold);
        job.wrap.max_width = (max_w - extra).max(40.0);
        let g = ctx.fonts_mut(|f| f.layout_job(job));
        w = w.max(g.size().x + extra + 4.0);
    }
    w.min(max_w)
}

fn day_separator(ui: &mut Ui, pal: &Palette, label: &str) {
    ui.add_space(4.0);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 18.0), Sense::hover());
    let g = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(12.0), pal.muted);
    let tw = g.size().x + 24.0;
    let c = r.center();
    ui.painter().hline((r.left() + 40.0)..=(c.x - tw / 2.0), c.y, Stroke::new(1.0, pal.border));
    ui.painter().hline((c.x + tw / 2.0)..=(r.right() - 40.0), c.y, Stroke::new(1.0, pal.border));
    ui.painter().galley(Pos2::new(c.x - g.size().x / 2.0, c.y - g.size().y / 2.0), g, pal.muted);
    ui.add_space(8.0);
}

/// A coloured notice above the messages. Returns true when its button was clicked.
fn banner(ui: &mut Ui, pal: &Palette, color: Color32, text: &str, button: &str, dismiss: Option<&mut bool>) -> bool {
    let mut clicked = false;
    egui::Frame::new()
        .fill(color.gamma_multiply(0.13))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.5)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 6))
        .outer_margin(Margin { left: 16, right: 16, top: 10, bottom: 0 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("🛡").color(color));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(d) = dismiss
                        && ui.add(egui::Button::new("✕").frame(false)).on_hover_text("Hide").clicked()
                    {
                        *d = true;
                    }
                    if ui.add(egui::Button::new(RichText::new(button).color(color).family(bold_family()))).clicked() {
                        clicked = true;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(text).size(13.0).color(pal.text)).truncate());
                    });
                });
            });
        });
    clicked
}
