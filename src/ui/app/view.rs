//! Main screens: top bar, computer list, welcome, search results, send-to-several.

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Align2, Color32, CornerRadius, FontId, Layout, RichText, Sense, vec2};
use lancc::netcheck::Severity;
use lancc::protocol::MsgKind;
use lancc::store::Status;
use lancc::APP_NAME;

/// One height for the buttons in the top bar and the Command mode switch.
pub(super) const TOP_H: f32 = 34.0;

impl App {
    pub(super) fn draw_topbar(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.horizontal_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(7), pal.accent);
            ui.painter().text(
                r.center() + vec2(0.0, -1.0),
                Align2::CENTER_CENTER,
                ">_",
                FontId::new(14.0, egui::FontFamily::Monospace),
                Color32::WHITE,
            );
            ui.label(RichText::new(APP_NAME).family(bold_family()).size(16.0).color(pal.text));
            // The search box starts where the conversation starts (right of the computer list).
            let target = if self.sidebar_right > 0.0 { self.sidebar_right + 20.0 } else { 0.0 };
            ui.add_space((target - ui.cursor().min.x).max(18.0));

            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .id(search_id())
                    .hint_text("🔍  Search history   (Ctrl+F)")
                    .desired_width(300.0)
                    .min_size(vec2(0.0, TOP_H))
                    .margin(Margin::symmetric(10, 8)),
            );
            if resp.changed() {
                self.run_search();
            }
            if !self.search.is_empty() {
                if ui.add(egui::Button::new("✕").frame(false)).on_hover_text("Clear search").clicked() {
                    self.search.clear();
                    self.search_results.clear();
                }
                if self.active.is_some() && ui.checkbox(&mut self.search_this_only, "This conversation only").changed() {
                    self.run_search();
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("⚙  Settings").size(13.5))
                            .corner_radius(CornerRadius::same(17))
                            .min_size(vec2(0.0, TOP_H)),
                    )
                    .clicked()
                {
                    actions.push(Action::OpenSettings);
                }
                let worst = self.checks().iter().map(|c| c.severity).max().unwrap_or(Severity::Ok);
                let (dot, text) = match worst {
                    Severity::Problem => (pal.danger, "Network problem — fix".to_string()),
                    Severity::Warning => (pal.warn, "Check network".to_string()),
                    _ => (pal.ok, format!("Online · {}", self.my_ip)),
                };
                let mut job = egui::text::LayoutJob::default();
                job.append("● ", 0.0, egui::TextFormat { font_id: FontId::proportional(12.0), color: dot, valign: Align::Center, ..Default::default() });
                job.append(&text, 0.0, egui::TextFormat { font_id: FontId::proportional(13.5), color: pal.text, valign: Align::Center, ..Default::default() });
                let r = ui
                    .add(
                        egui::Button::new(job)
                            .fill(pal.surface)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(17))
                            .min_size(vec2(0.0, TOP_H)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Network check: see whether other PCs can reach this one");
                if r.clicked() {
                    actions.push(Action::OpenNetCheck);
                }
                let dnd = self.settings.do_not_disturb;
                // Green while notifications are on; amber for Do Not Disturb.
                let (label, fill, fg) = if dnd {
                    ("🌙  Do Not Disturb", pal.warn.gamma_multiply(0.22), pal.warn)
                } else {
                    ("🔔  Notifications on", pal.ok.gamma_multiply(0.18), pal.ok)
                };
                if ui
                    .add(
                        egui::Button::new(RichText::new(label).size(13.5).color(fg))
                            .fill(fill)
                            .stroke(Stroke::new(1.0, fg))
                            .corner_radius(CornerRadius::same(17))
                            .min_size(vec2(0.0, TOP_H)),
                    )
                    .on_hover_text("Do Not Disturb pauses desktop notifications. Messages still arrive.")
                    .clicked()
                {
                    actions.push(Action::ToggleDnd);
                }
                // Red while a newer version is waiting on GitHub.
                self.draw_update_button(ui);
            });
        });
    }

    fn sorted_peer_ids(&self) -> Vec<String> {
        let mut v: Vec<&Peer> = self.peers.iter().collect();
        v.sort_by(|a, b| {
            // The 🏠 Home chat stays at the top, then online computers, most recent first.
            super::homebot::is_bot(&b.rec.device_id)
                .cmp(&super::homebot::is_bot(&a.rec.device_id))
                .then(b.online().cmp(&a.online()))
                .then(b.rec.last_activity.cmp(&a.rec.last_activity))
                .then(a.name().to_lowercase().cmp(&b.name().to_lowercase()))
        });
        v.into_iter().map(|p| p.rec.device_id.clone()).collect()
    }

    pub(super) fn draw_sidebar(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        egui::Panel::bottom("this-pc")
            .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin::symmetric(14, 10)))
            .show(ui, |ui| {
                let r = ui.max_rect();
                ui.painter().hline(r.x_range(), r.top() - 10.0, Stroke::new(1.0, pal.border));
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                    device_icon(ui.painter(), r.center(), self.mobile, pal.muted);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(format!("{} · {}", if self.mobile { "This device" } else { "This PC" }, self.settings.display_name)).family(bold_family()).size(13.0),
                        );
                        ui.label(
                            RichText::new(format!("{} · port {}", self.my_ip, self.settings.port)).size(12.0).color(pal.muted),
                        );
                    });
                });
                // How busy this PC is: three bars, updated every second.
                if let Some(u) = self.usage.as_ref().and_then(|u| u.lock().ok().map(|g| *g)) {
                    ui.add_space(3.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let gb = |mb: u64| mb as f32 / 1024.0;
                    usage_bar(ui, pal, "CPU", u.cpu, Color32::from_rgb(0x3d, 0x8b, 0xfd), "Processor in use".to_string());
                    usage_bar(
                        ui,
                        pal,
                        "RAM",
                        u.ram,
                        Color32::from_rgb(0xa8, 0x55, 0xf7),
                        format!("Memory: {:.1} GB of {:.1} GB in use", gb(u.ram_used_mb), gb(u.ram_total_mb)),
                    );
                    usage_bar(
                        ui,
                        pal,
                        "GPU",
                        u.gpu,
                        Color32::from_rgb(0x22, 0xc5, 0x5e),
                        if u.gpu.is_some() { "Graphics card in use (busiest engine, like Task Manager)".to_string() } else { "Graphics card load isn't available on this PC".to_string() },
                    );
                }
            });

        egui::Frame::new().inner_margin(Margin { left: 14, right: 10, top: 14, bottom: 6 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Devices").family(bold_family()).size(15.0));
                let online = self.peers.iter().filter(|p| p.online() && !super::homebot::is_bot(&p.rec.device_id)).count();
                widgets::pill(ui, format!("{online} online"), pal.ok, pal.ok.gamma_multiply(0.15));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(RichText::new("+").size(15.0)).min_size(vec2(28.0, 28.0)))
                        .on_hover_text("Add a PC by its IP address")
                        .clicked()
                    {
                        actions.push(Action::OpenAddPeer);
                    }
                });
            });
            ui.add_space(4.0);
            let multi = self.multi;
            let label = if multi { "☑  Sending to several — done" } else { "☐  Send to several devices" };
            let b = egui::Button::new(RichText::new(label).size(13.0).color(if multi { pal.accent } else { pal.muted }))
                .fill(if multi { pal.accent_soft } else { Color32::TRANSPARENT })
                .stroke(Stroke::new(1.0, if multi { pal.accent } else { pal.border }))
                .min_size(vec2(ui.available_width(), 28.0));
            if ui.add(b).clicked() {
                actions.push(Action::ToggleMulti);
            }
        });

        let ids = self.sorted_peer_ids();
        let mut rows: Vec<(String, Rect)> = Vec::new();
        egui::ScrollArea::vertical().id_salt("peer-list").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(2.0);
            if ids.is_empty() {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| {
                    ui.add(egui::Spinner::new().size(22.0).color(pal.accent));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Looking for devices…").color(pal.text));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Open LAN Command Chat on another PC on this network and it will appear here.")
                            .size(12.5)
                            .color(pal.muted),
                    );
                    ui.add_space(8.0);
                    if ui.link("Add a PC by address").clicked() {
                        actions.push(Action::OpenAddPeer);
                    }
                    if ui.link("Run a network check").clicked() {
                        actions.push(Action::OpenNetCheck);
                    }
                });
            }
            let mut shown_offline_header = false;
            for id in ids {
                let Some(p) = self.peer(&id) else { continue };
                if !p.online() && !shown_offline_header {
                    shown_offline_header = true;
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.label(RichText::new("OFFLINE").size(11.0).color(pal.muted));
                    });
                }
                let selected = if self.multi { self.multi_sel.contains(&id) } else { self.active.as_deref() == Some(&id) };
                let r = device_row(ui, pal, p, selected, self.multi);
                rows.push((id.clone(), r.rect.intersect(ui.clip_rect())));
                // Small "remove" button on the hovered row (PC); phones use the ⋯ menu in the conversation.
                let mut remove_clicked = false;
                if !self.mobile && !self.multi && ui.rect_contains_pointer(r.rect) {
                    // Drawn on top of the row without taking room in the list (adding it as a widget
                    // moved the rows below while the pointer was over a device).
                    let br = Rect::from_center_size(Pos2::new(r.rect.right() - 26.0, r.rect.top() + 42.0), vec2(24.0, 22.0));
                    let b = ui.interact(br, egui::Id::unique(("remove-peer", &id)), Sense::click()).on_hover_text("Remove from list");
                    if b.hovered() {
                        ui.painter().rect_filled(br, CornerRadius::same(5), pal.danger.gamma_multiply(0.15));
                    }
                    ui.painter().text(
                        br.center(),
                        Align2::CENTER_CENTER,
                        "✕",
                        FontId::proportional(12.0),
                        if b.hovered() { pal.danger } else { pal.muted },
                    );
                    if b.clicked() {
                        remove_clicked = true;
                        actions.push(Action::RemovePeer(id.clone()));
                    }
                }
                if r.clicked() && !remove_clicked {
                    actions.push(if self.multi { Action::ToggleMultiSel(id.clone()) } else { Action::SelectPeer(id.clone()) });
                }
                r.context_menu(|ui| {
                    if !super::homebot::is_bot(&id) && ui.button("🖥 See and control screen…").clicked() {
                        actions.push(Action::RemoteView(id.clone()));
                        ui.close();
                    }
                    if ui.button("Copy IP address").clicked() {
                        actions.push(Action::Copy(p.rec.ip.clone(), "IP address"));
                        ui.close();
                    }
                    // Two network cards (or cable + Wi-Fi): choose which address to use.
                    let ips = p.live_addrs();
                    if !super::homebot::is_bot(&id) && (ips.len() > 1 || p.preferred.is_some()) {
                        ui.separator();
                        ui.label(RichText::new("Address to use").size(12.0).color(pal.muted));
                        if ui.radio(p.preferred.is_none(), "Automatic").clicked() {
                            actions.push(Action::PreferIp(id.clone(), None));
                            ui.close();
                        }
                        for ip in ips {
                            let label = if ip.to_string() == p.rec.ip { format!("{ip}   (in use)") } else { ip.to_string() };
                            if ui.radio(p.preferred == Some(ip), label).clicked() {
                                actions.push(Action::PreferIp(id.clone(), Some(ip)));
                                ui.close();
                            }
                        }
                    }
                    if ui.button("Verify safety code…").clicked() {
                        actions.push(Action::Verify(id.clone()));
                        ui.close();
                    }
                    if ui.button("Clear conversation history…").clicked() {
                        actions.push(Action::ClearHistory(id.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(RichText::new("Remove from list…").color(pal.danger)).clicked() {
                        actions.push(Action::RemovePeer(id.clone()));
                        ui.close();
                    }
                });
            }
        });
        self.peer_rows = rows;
    }

    pub(super) fn draw_welcome(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.add_space((ui.available_height() * 0.2).max(20.0));
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(16), pal.accent_soft);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, ">_", FontId::new(26.0, egui::FontFamily::Monospace), pal.accent);
            ui.add_space(14.0);
            let online = self.peers.iter().filter(|p| p.online() && !super::homebot::is_bot(&p.rec.device_id)).count();
            let title = if online > 0 { "Choose a computer to start" } else { "Looking for computers on your network" };
            ui.label(RichText::new(title).family(bold_family()).size(21.0));
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Send commands, code and screenshots to other PCs on this network.\nEverything stays on your local network and is encrypted end to end.",
                )
                .color(pal.muted),
            );
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - 430.0) / 2.0).max(0.0));
                if widgets::primary_button(ui, pal, "  Run network check  ").clicked() {
                    actions.push(Action::OpenNetCheck);
                }
                if ui.add(egui::Button::new("Add PC by address").min_size(vec2(0.0, 30.0))).clicked() {
                    actions.push(Action::OpenAddPeer);
                }
                if ui.add(egui::Button::new("Send to several").min_size(vec2(0.0, 30.0))).clicked() {
                    actions.push(Action::ToggleMulti);
                }
            });
            ui.add_space(26.0);
            for (k, v) in [
                ("Enter", "send"),
                ("Shift+Enter", "new line"),
                ("Ctrl+Enter", "send as command"),
                ("Ctrl+V", "paste text or a screenshot"),
                ("Ctrl+Shift+S", "take a screenshot"),
            ] {
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - 300.0) / 2.0).max(0.0));
                    widgets::pill(ui, k, pal.text, pal.surface);
                    ui.label(RichText::new(v).size(13.0).color(pal.muted));
                });
            }
        });
    }

    pub(super) fn draw_multi(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        let names: Vec<String> =
            self.multi_sel.iter().filter_map(|id| self.peer(id).map(|p| p.name().to_string())).collect();
        egui::Panel::top("multi-header")
            .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin { left: 20, right: 14, top: 12, bottom: 12 }))
            .show(ui, |ui| {
                ui.label(RichText::new("Send to several computers").family(bold_family()).size(16.5));
                ui.add_space(2.0);
                if names.is_empty() {
                    ui.label(RichText::new("Tick the computers on the left that should receive the message.").color(pal.muted));
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("To:").color(pal.muted));
                        for n in &names {
                            widgets::pill(ui, n, pal.accent, pal.accent_soft);
                        }
                    });
                }
            });
        egui::Panel::bottom("multi-composer")
            .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 12 }))
            .show(ui, |ui| self.draw_composer(ui, pal, actions, &names));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(14.0);
            if self.group_log.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    ui.label(RichText::new("Messages you send here go to every selected computer").size(15.0));
                    ui.label(
                        RichText::new("Each copy also appears in that computer's own conversation, with its own delivery status.")
                            .color(pal.muted),
                    );
                });
            }
            for g in self.group_log.iter().rev() {
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    egui::Frame::new()
                        .fill(pal.surface)
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width((ui.available_width() - 36.0).min(720.0));
                            ui.label(RichText::new(&g.snippet).color(pal.text));
                            ui.label(RichText::new(widgets::clock(g.ts)).size(11.5).color(pal.muted));
                            for (pid, mid) in &g.items {
                                let name = self.peer(pid).map(|p| p.name().to_string()).unwrap_or_default();
                                // Scheduled items: the chat may have been let go of to save memory.
                                let status = self
                                    .convs
                                    .get(pid)
                                    .and_then(|c| c.iter().find(|m| &m.rec.id == mid))
                                    .map(|m| m.rec.status)
                                    .or_else(|| self.store.message(mid).map(|m| m.status));
                                ui.horizontal(|ui| {
                                    let (t, c) = match status {
                                        Some(Status::Delivered) => ("✔✔ Delivered", pal.ok),
                                        Some(Status::Failed) => ("⚠ Not delivered", pal.danger),
                                        _ => ("◷ Sending…", pal.muted),
                                    };
                                    ui.label(RichText::new(name).size(13.0));
                                    ui.label(RichText::new(t).size(12.0).color(c));
                                    if status == Some(Status::Failed)
                                        && ui
                                            .add(egui::Button::new(RichText::new("⟳ Retry").size(12.0).color(pal.accent)).frame(false))
                                            .clicked()
                                    {
                                        actions.push(Action::Retry(mid.clone()));
                                    }
                                });
                            }
                        });
                });
                ui.add_space(8.0);
            }
        });
    }
}

/// A search result ready to draw: snippet and highlighted text are made once, on arrival.
pub(super) struct SearchHit {
    pub(super) msg: MessageRecord,
    pub(super) text: String,
    pub(super) job: egui::text::LayoutJob,
    /// Height drawn last frame, so rows scrolled out of sight are skipped without measuring them.
    height: f32,
}

impl App {
    /// Results just arrived: prepare them once instead of at every frame.
    pub(super) fn set_search_hits(&mut self, rows: Vec<MessageRecord>, query: &str, pal: &Palette) {
        self.search_pal = Some(*pal);
        self.search_results = rows
            .into_iter()
            .map(|msg| {
                let text =
                    if msg.kind == MsgKind::File { super::files::file_snippet(&msg) } else { markdown::snippet(&msg.text, 220) };
                SearchHit { job: highlight_job(&text, query, pal), msg, text, height: 80.0 }
            })
            .collect();
    }

    pub(super) fn draw_search(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        egui::Frame::new().inner_margin(Margin { left: 22, right: 22, top: 16, bottom: 8 }).show(ui, |ui| {
            let n = self.search_results.len();
            ui.label(
                RichText::new(format!("{} result{} for \"{}\"", n, if n == 1 { "" } else { "s" }, self.search.trim()))
                    .family(bold_family())
                    .size(16.0),
            );
            ui.label(RichText::new("History is stored only on this PC. Click a result to open it.").size(12.5).color(pal.muted));
        });
        // A theme change gives the highlights the new colours (once per result, not per frame).
        if self.search_pal.is_some_and(|p| p.text != pal.text || p.warn != pal.warn) {
            for h in &mut self.search_results {
                h.job = highlight_job(&h.text, self.search.trim(), pal);
            }
            self.search_pal = Some(*pal);
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for i in 0..self.search_results.len() {
                // Rows outside the view are laid out as blank space, not drawn.
                let h = self.search_results[i].height;
                if !ui.is_rect_visible(Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), h))) {
                    ui.add_space(h + 6.0);
                    continue;
                }
                let hit = &self.search_results[i];
                let (peer_id, msg_id) = (hit.msg.peer_id.clone(), hit.msg.id.clone());
                let (ts, outgoing, is_image) = (hit.msg.ts, hit.msg.outgoing, hit.msg.kind == MsgKind::Image);
                let job = hit.job.clone();
                let name = self.peer(&peer_id).map(|p| p.name().to_string()).unwrap_or_else(|| "Unknown PC".into());
                let who = if outgoing { format!("You → {name}") } else { format!("{name} → You") };
                let resp = ui
                    .horizontal(|ui| {
                        ui.add_space(14.0);
                        egui::Frame::new()
                            .fill(pal.surface)
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width() - 28.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(who).family(bold_family()).size(13.0));
                                    ui.label(
                                        RichText::new(format!("{} {}", widgets::day_label(ts), widgets::clock(ts)))
                                            .size(12.0)
                                            .color(pal.muted),
                                    );
                                    if is_image {
                                        ui.label(RichText::new("📷").size(12.0));
                                    }
                                });
                                ui.add(egui::Label::new(job).wrap());
                            })
                            .response
                    })
                    .inner
                    .interact(Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                self.search_results[i].height = resp.rect.height();
                if resp.clicked() {
                    actions.push(Action::OpenSearchResult(peer_id, msg_id));
                }
                ui.add_space(6.0);
            }
        });
    }
}

/// One row of the computer list.
/// One load bar: label, coloured bar and percentage.
fn usage_bar(ui: &mut Ui, pal: &Palette, label: &str, value: Option<f32>, color: Color32, tip: String) {
    // Compact: a thin bar between a short label and the percentage.
    let row_h = 12.0;
    let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
    let p = ui.painter();
    let small = FontId::monospace(9.5);
    p.text(Pos2::new(row.left(), row.center().y), Align2::LEFT_CENTER, label, small.clone(), pal.muted);
    let bar = Rect::from_min_max(Pos2::new(row.left() + 28.0, row.center().y - 2.0), Pos2::new(row.right() - 32.0, row.center().y + 2.0));
    p.rect_filled(bar, CornerRadius::same(2), if pal.dark { Color32::from_white_alpha(18) } else { Color32::from_black_alpha(18) });
    if let Some(v) = value {
        let f = (v / 100.0).clamp(0.0, 1.0);
        if f > 0.0 {
            let fill = Rect::from_min_size(bar.min, vec2((bar.width() * f).max(3.0), bar.height()));
            p.rect_filled(fill, CornerRadius::same(2), color);
        }
    }
    let text = value.map(|v| format!("{:.0}%", v.clamp(0.0, 100.0))).unwrap_or_else(|| "—".to_string());
    p.text(Pos2::new(row.right(), row.center().y), Align2::RIGHT_CENTER, text, small, pal.muted);
    resp.on_hover_text(tip);
}

/// A small drawn icon: a phone (Android) or a monitor on its stand (PC).
pub(super) fn device_icon(painter: &egui::Painter, center: Pos2, phone: bool, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    if phone {
        let body = Rect::from_center_size(center, vec2(10.0, 16.0));
        painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
        painter.line_segment([Pos2::new(center.x - 1.5, body.bottom() - 3.0), Pos2::new(center.x + 1.5, body.bottom() - 3.0)], stroke);
    } else {
        let screen = Rect::from_center_size(center - vec2(0.0, 2.0), vec2(16.0, 11.0));
        painter.rect_stroke(screen, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
        painter.line_segment([Pos2::new(center.x, screen.bottom()), Pos2::new(center.x, screen.bottom() + 3.0)], stroke);
        painter.line_segment([Pos2::new(center.x - 4.0, screen.bottom() + 3.5), Pos2::new(center.x + 4.0, screen.bottom() + 3.5)], stroke);
    }
}

/// The device row that holds the point (rows scrolled out of sight are empty and never match).
pub(super) fn row_at(rows: &[(String, Rect)], pos: Pos2) -> Option<&(String, Rect)> {
    rows.iter().find(|(_, r)| r.contains(pos))
}

pub(super) fn device_row(ui: &mut Ui, pal: &Palette, p: &Peer, selected: bool, multi: bool) -> egui::Response {
    // Every address it's visible at from here, one per line (the one in use first).
    let ips = if super::homebot::is_bot(&p.rec.device_id) { Vec::new() } else { p.live_addrs() };
    let shown = ips.len().clamp(1, 4);
    let h = 60.0 + 16.0 * (shown - 1) as f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let painter = ui.painter_at(rect);
    let card = rect.shrink2(vec2(8.0, 2.0));
    let bg = if selected {
        pal.selected
    } else if resp.hovered() {
        pal.surface_hover
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(card, CornerRadius::same(9), bg);
    if selected && !multi {
        painter.rect_filled(Rect::from_min_size(card.min + vec2(0.0, 14.0), vec2(3.0, h - 32.0)), 2.0, pal.accent);
    }
    let online = p.online();
    let x0 = card.left() + 14.0;
    if multi {
        let b = Rect::from_center_size(Pos2::new(x0 + 5.0, card.top() + 20.0), vec2(16.0, 16.0));
        if selected {
            painter.rect_filled(b, 4.0, pal.accent);
            painter.text(b.center(), Align2::CENTER_CENTER, "✔", FontId::proportional(11.0), Color32::WHITE);
        } else {
            painter.rect_stroke(b, 4.0, Stroke::new(1.5, pal.muted), egui::StrokeKind::Inside);
        }
    } else {
        let c = if p.mismatch.is_some() {
            pal.danger
        } else if online {
            p.dot_color(pal)
        } else {
            pal.muted.gamma_multiply(0.7)
        };
        if super::homebot::is_bot(&p.rec.device_id) {
            painter.circle_filled(Pos2::new(x0 + 5.0, card.top() + 20.0), 4.5, c);
        } else {
            // A phone for Android devices, a monitor for PCs; the status dot sits on its corner.
            let ink = if online { pal.text.gamma_multiply(0.85) } else { pal.muted };
            let center = Pos2::new(x0 + 6.0, card.top() + 21.0);
            device_icon(&painter, center, p.rec.os == "android", ink);
            let dot = center + vec2(7.0, 6.0);
            painter.circle_filled(dot, 4.5, if selected { pal.selected } else { pal.panel });
            painter.circle_filled(dot, 3.2, c);
        }
    }
    let tx = x0 + 24.0;
    let name_color = if online { pal.text } else { pal.muted };
    let name_g = painter.layout_no_wrap(truncate(p.name(), 24), FontId::new(14.5, bold_family()), name_color);
    let name_w = name_g.size().x;
    painter.galley(Pos2::new(tx, card.top() + 10.0), name_g, name_color);
    let mut bx = tx + name_w + 6.0;
    if p.rec.verified {
        painter.text(Pos2::new(bx, card.top() + 12.0), Align2::LEFT_TOP, "🛡", FontId::proportional(11.5), pal.ok);
        bx += 18.0;
    }
    // Green "2FA": its remote control needs an authenticator code too.
    if p.two_fa {
        let r = Rect::from_min_size(Pos2::new(bx, card.top() + 11.0), vec2(28.0, 15.0));
        painter.rect_filled(r, CornerRadius::same(4), pal.ok.gamma_multiply(0.18));
        painter.rect_stroke(r, CornerRadius::same(4), egui::Stroke::new(1.0, pal.ok), egui::StrokeKind::Inside);
        painter.text(r.center(), Align2::CENTER_CENTER, "2FA", FontId::new(9.5, bold_family()), pal.ok);
    }
    let host = if p.rec.host.is_empty() || p.rec.host == p.rec.name { String::new() } else { format!(" · {}", p.rec.host) };
    if ips.len() <= 1 {
        let sub = format!("{}{host}", p.rec.ip);
        painter.text(Pos2::new(tx, card.top() + 33.0), Align2::LEFT_TOP, truncate(&sub, 32), FontId::proportional(12.0), pal.muted);
    } else {
        for (i, ip) in ips.iter().take(shown).enumerate() {
            let star = if p.preferred == Some(*ip) { " ★" } else { "" };
            let line = if i == 0 { format!("{ip}{star}{host}") } else { format!("{ip}{star}") };
            // The address in use is a little brighter than the others.
            let color = if i == 0 { pal.text.gamma_multiply(0.85) } else { pal.muted };
            painter.text(
                Pos2::new(tx, card.top() + 33.0 + 16.0 * i as f32),
                Align2::LEFT_TOP,
                truncate(&line, 32),
                FontId::proportional(12.0),
                color,
            );
        }
    }
    let when = if p.rec.last_activity > 0 {
        widgets::relative(p.rec.last_activity)
    } else if online {
        "online".into()
    } else {
        widgets::relative(p.rec.last_seen)
    };
    painter.text(Pos2::new(card.right() - 10.0, card.top() + 12.0), Align2::RIGHT_TOP, when, FontId::proportional(11.5), pal.muted);
    if p.unread > 0 {
        let c = Pos2::new(card.right() - 20.0, card.top() + 41.0);
        let txt = if p.unread > 99 { "99+".to_string() } else { p.unread.to_string() };
        let w = (txt.len() as f32 * 7.0 + 12.0).max(20.0);
        painter.rect_filled(Rect::from_center_size(c, vec2(w, 19.0)), 10.0, pal.accent);
        painter.text(c, Align2::CENTER_CENTER, txt, FontId::new(11.5, bold_family()), Color32::WHITE);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

pub(super) fn highlight_job(text: &str, q: &str, pal: &Palette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let normal = egui::TextFormat { font_id: FontId::proportional(13.5), color: pal.text, ..Default::default() };
    let hl = egui::TextFormat {
        font_id: FontId::new(13.5, bold_family()),
        color: pal.text,
        background: pal.warn.gamma_multiply(0.35),
        ..Default::default()
    };
    let mut i = 0;
    let lower = text.to_lowercase();
    let ql = q.to_lowercase();
    // Highlight only when lower-casing kept byte offsets stable.
    if !ql.is_empty() && lower.len() == text.len() {
        while let Some(pos) = lower[i..].find(&ql) {
            let s = i + pos;
            job.append(&text[i..s], 0.0, normal.clone());
            job.append(&text[s..s + ql.len()], 0.0, hl.clone());
            i = s + ql.len();
        }
    }
    job.append(&text[i..], 0.0, normal);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_to_device_row() {
        let row = |y: f32, h: f32| Rect::from_min_size(Pos2::new(0.0, y), vec2(300.0, h));
        let rows = vec![("a".to_string(), row(0.0, 60.0)), ("b".to_string(), row(60.0, 60.0)), ("gone".to_string(), Rect::NOTHING)];
        assert_eq!(row_at(&rows, Pos2::new(10.0, 30.0)).map(|r| r.0.as_str()), Some("a"));
        assert_eq!(row_at(&rows, Pos2::new(10.0, 75.0)).map(|r| r.0.as_str()), Some("b"));
        assert!(row_at(&rows, Pos2::new(350.0, 75.0)).is_none(), "right of the list");
        assert!(row_at(&rows, Pos2::new(10.0, 200.0)).is_none(), "below the last row");
    }
}
