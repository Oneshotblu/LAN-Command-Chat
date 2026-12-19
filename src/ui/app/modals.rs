//! Dialogs: Settings, Network check, Add PC, Verify, Clear history, screenshot crop,
//! image viewer, plus toasts and the drag-and-drop overlay.

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Align2, Color32, CornerRadius, FontId, Key, Layout, RichText, Sense, vec2};
use lancc::crypto::{fingerprint, safety_code};
use lancc::netcheck::Severity;
use lancc::{DEFAULT_MESSAGE_PORT, DISCOVERY_PORT};

impl App {
    pub(super) fn draw_modals(&mut self, ctx: &egui::Context, pal: &Palette, actions: &mut Vec<Action>) {
        let frame = egui::Frame::new()
            .fill(pal.panel)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(22));
        if self.settings_draft.is_some() {
            self.draw_settings(ctx, pal, frame);
        }
        if self.netcheck_open {
            self.draw_netcheck(ctx, pal, frame, actions);
        }
        if self.add_peer.is_some() {
            self.draw_add_peer(ctx, pal, frame);
        }
        if self.verify.is_some() {
            self.draw_verify(ctx, pal, frame);
        }
        if self.confirm_clear.is_some() {
            self.draw_confirm_clear(ctx, pal, frame);
        }
        if self.confirm_remove.is_some() {
            self.draw_confirm_remove(ctx, pal, frame);
        }
        if self.confirm_delete.is_some() {
            self.draw_confirm_delete(ctx, pal, frame);
        }
        if self.confirm_open.is_some() {
            self.draw_confirm_open(ctx, pal, frame);
        }
        if self.confirm_run.is_some() {
            self.draw_confirm_run(ctx, pal, frame);
        }
        if self.file_browser.is_some() {
            self.draw_file_browser(ctx, pal);
        }
        if self.crop.is_some() {
            self.draw_crop(ctx, pal, frame);
        }
        if self.viewer.is_some() {
            self.draw_viewer(ctx, pal, actions);
        }
        if self.gallery.is_some() {
            self.draw_gallery(ctx, pal);
        }
        if self.msg_menu.is_some() {
            self.draw_message_menu(ctx, pal, actions);
        }
        if self.update.confirm {
            self.draw_update_dialog(ctx, pal, frame);
        }
        if self.remote.ask.is_some() {
            self.draw_remote_ask(ctx, pal, frame);
        }
        if self.apk_dialog.is_some() {
            self.draw_apk_dialog(ctx, pal, frame);
        }
        // Last, so it sits on top of anything else that's open.
        if self.remote.pending.is_some() {
            self.draw_remote_prompt(ctx, pal, frame);
        }
    }

    fn draw_settings(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let mut save = false;
        let mut cancel = false;
        let mut install_now = false;
        let mut check_now = false;
        let mut open_apk = false;
        let update_status = self.update.status.clone();
        let updates_ok = self.updates_supported() && !self.opts.demo;
        let fp = self.identity.fingerprint();
        let demo = self.opts.demo;
        let mobile = self.mobile;
        let mut keep_awake = self.settings.keep_awake_min;
        let demo_bottom = demo && self.opts.view.as_deref().is_some_and(|v| v.contains("remote-2fa"));
        let width = dialog_width(ctx, 540.0);
        let frame = if mobile { frame.inner_margin(Margin::same(16)) } else { frame };
        let r = egui::Modal::new(Id::unique("settings")).frame(frame).show(ctx, |ui| {
            let Some(d) = self.settings_draft.as_mut() else { return };
            ui.set_width(width);
            ui.label(RichText::new("Settings").family(bold_family()).size(20.0));
            ui.add_space(10.0);
            if mobile {
                egui::ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.65).show(ui, |ui| {
                    let head = |ui: &mut Ui, t: &str| ui.label(RichText::new(t).family(bold_family()).size(14.0));
                    head(ui, "Display name");
                    ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(width).margin(Margin::symmetric(8, 8)));
                    ui.add_space(8.0);
                    head(ui, "Network port");
                    ui.add(egui::TextEdit::singleline(&mut d.port).desired_width(110.0).margin(Margin::symmetric(8, 8)));
                    ui.label(RichText::new(format!("Default {DEFAULT_MESSAGE_PORT}. Other devices pick up a new port automatically.")).size(12.0).color(pal.muted));
                    ui.add_space(8.0);
                    head(ui, "Theme");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut d.theme, ThemeChoice::System, "Phone setting");
                        ui.selectable_value(&mut d.theme, ThemeChoice::Light, "Light");
                        ui.selectable_value(&mut d.theme, ThemeChoice::Dark, "Dark");
                    });
                    ui.add_space(8.0);
                    head(ui, "Notifications");
                    ui.checkbox(&mut d.notifications, "Notify me about new messages");
                    ui.add_space(8.0);
                    head(ui, "Stay connected with the screen off");
                    ui.horizontal_wrapped(|ui| {
                        for (min, label) in [(0, "Off"), (15, "15 min"), (30, "30 min"), (60, "60 min"), (-1, "Always")] {
                            ui.selectable_value(&mut keep_awake, min, label);
                        }
                    });
                    ui.add(egui::Label::new(RichText::new("Keeps receiving messages and files for this long after the screen turns off. Uses more battery.").size(12.0).color(pal.muted)).wrap());
                    ui.add_space(8.0);
                    head(ui, "Network");
                    ui.add(egui::Label::new(RichText::new("Works only on local Wi-Fi. Mobile data is never used; nothing leaves your network.").size(12.5).color(pal.muted)).wrap());
                    ui.add_space(8.0);
                    head(ui, "Home bot");
                    home_bot_section(ui, ctx, d, pal, width);
                    ui.add_space(8.0);
                    head(ui, "Remote control");
                    super::remote::remote_settings(ui, d, pal, width);
                    ui.add_space(8.0);
                    head(ui, "Security");
                    ui.label(RichText::new(format!("This device's key: {fp}")).monospace().size(12.5));
                    ui.add(egui::Label::new(RichText::new("Messages are end-to-end encrypted (Noise XX: X25519 + ChaCha20-Poly1305). History stays on this phone.").size(12.0).color(pal.muted)).wrap());
                });
            } else {
            let mut area = egui::ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.66);
            if demo_bottom {
                area = area.vertical_scroll_offset(640.0); // demo picture of the last sections
            }
            area.show(ui, |ui| {
            egui::Grid::new("settings-grid").num_columns(2).spacing([18.0, 14.0]).show(ui, |ui| {
                ui.label("Display name");
                ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(320.0));
                ui.end_row();

                ui.label("History folder");
                ui.vertical(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.history_dir).desired_width(320.0));
                    ui.horizontal(|ui| {
                        if ui.button("Choose…").clicked()
                            && let Some(p) = pick_folder()
                        {
                            d.history_dir = p.display().to_string();
                        }
                        if ui.button("Open folder").clicked() && !demo {
                            let _ = std::fs::create_dir_all(&d.history_dir);
                            platform::shell_open(&d.history_dir);
                        }
                    });
                    ui.label(RichText::new("Messages and screenshots are kept here, on this PC only.").size(12.0).color(pal.muted));
                });
                ui.end_row();

                ui.label("Start with Windows");
                ui.checkbox(&mut d.startup, "Open LAN Command Chat when I sign in");
                ui.end_row();

                ui.label("Network port");
                ui.vertical(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.port).desired_width(90.0));
                    ui.label(
                        RichText::new(format!("Default {DEFAULT_MESSAGE_PORT}. Other PCs pick up a new port automatically."))
                            .size(12.0)
                            .color(pal.muted),
                    );
                });
                ui.end_row();

                ui.label("Theme");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut d.theme, ThemeChoice::System, "Match Windows");
                    ui.selectable_value(&mut d.theme, ThemeChoice::Light, "Light");
                    ui.selectable_value(&mut d.theme, ThemeChoice::Dark, "Dark");
                });
                ui.end_row();

                ui.label("Notifications");
                ui.vertical(|ui| {
                    ui.checkbox(&mut d.notifications, "Show a desktop notification for new messages");
                    if !cfg!(target_os = "android") {
                        ui.checkbox(&mut d.presence_alerts, "Tell me when a device comes online or goes offline");
                    }
                });
                ui.end_row();

                ui.label("System load");
                ui.checkbox(&mut d.show_usage, "Show CPU, RAM and GPU bars under this PC's name");
                ui.end_row();

                if cfg!(windows) {
                    ui.label("Closing");
                    ui.checkbox(
                        &mut d.close_to_tray,
                        "✕ keeps it running in the notification area (to quit: right-click its icon › Quit)",
                    );
                    ui.end_row();
                }

                ui.label("Updates");
                ui.vertical(|ui| {
                    if updates_ok {
                        ui.checkbox(&mut d.check_updates, "Check GitHub for new versions (at start, then every 6 hours)");
                        ui.horizontal(|ui| {
                            if ui.button("Check now").clicked() {
                                check_now = true;
                            }
                            if let Some(s) = &update_status {
                                ui.label(RichText::new(s).size(12.5).color(pal.muted));
                            }
                        });
                    } else {
                        ui.label(RichText::new("Not available in this version.").size(12.5).color(pal.muted));
                    }
                });
                ui.end_row();

                ui.label("Command mode");
                ui.vertical(|ui| {
                    ui.checkbox(&mut d.cmd_side, "Open the command box in a side panel");
                    ui.label(
                        RichText::new("Docked at the right of the chat; ⧉ Detach opens it in its own window, ⇤ Dock (or closing that window) puts it back.")
                            .size(12.0)
                            .color(pal.muted),
                    );
                });
                ui.end_row();

                ui.label("Home bot");
                ui.vertical(|ui| home_bot_section(ui, ctx, d, pal, 320.0));
                ui.end_row();

                ui.label("Remote control");
                ui.vertical(|ui| {
                    ui.set_max_width(340.0);
                    super::remote::remote_settings(ui, d, pal, 320.0)
                });
                ui.end_row();

                ui.label("Installation");
                ui.vertical(|ui| {
                    if demo {
                        ui.label(RichText::new("Demo mode — nothing is installed.").size(12.5).color(pal.muted));
                    } else if lancc::install::running_installed_copy() {
                        ui.label(RichText::new("Installed for this user. Remove it from Windows Settings › Apps.").size(12.5).color(pal.muted));
                    } else {
                        if ui.button("Install on this PC").on_hover_text("Adds Start menu and desktop shortcuts; no admin rights needed").clicked() {
                            install_now = true;
                        }
                        ui.label(RichText::new("You're running a portable copy. Installing adds Start menu and desktop shortcuts.").size(12.0).color(pal.muted));
                    }
                });
                ui.end_row();

                ui.label("Android app");
                ui.vertical(|ui| {
                    if cfg!(windows) {
                        if ui.button("Get the Android app").on_hover_text("Install it on a phone on the same Wi-Fi with a QR code (no internet needed)").clicked() {
                            open_apk = true;
                        }
                        ui.label(RichText::new("For Android 8 and newer, on the same Wi-Fi.").size(12.0).color(pal.muted));
                    } else {
                        ui.label(RichText::new("Only on Windows.").size(12.5).color(pal.muted));
                    }
                });
                ui.end_row();

                ui.label("Security");
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("This PC's key: {fp}")).monospace().size(12.5));
                    ui.label(
                        RichText::new("Messages are end-to-end encrypted between PCs (Noise XX: X25519 + ChaCha20-Poly1305).")
                            .size(12.0)
                            .color(pal.muted),
                    );
                });
                ui.end_row();
            });
            });
            }
            // About: the app name, the version and how the numbering works.
            ui.add_space(10.0);
            ui.label(RichText::new("About").family(bold_family()).size(14.0));
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(lancc::APP_NAME).size(12.5));
                ui.label(RichText::new(format!("Version {}", lancc::VERSION)).size(12.5).color(pal.muted));
            });
            ui.add(egui::Label::new(RichText::new("Versions: MAJOR.MINOR.PATCH — patch = fixes, minor = new features, major = big changes.").size(12.0).color(pal.muted)).wrap());
            if let Some(e) = &d.error {
                ui.add_space(6.0);
                ui.label(RichText::new(e).color(pal.danger));
            }
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary_button(ui, pal, "   Save   ").clicked() {
                    save = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 30.0))).clicked() {
                    cancel = true;
                }
            });
        });
        if check_now {
            self.check_updates_now();
        }
        if open_apk {
            self.open_apk_dialog();
        }
        if install_now {
            match lancc::install::install(&platform::current_exe()) {
                Ok(_) => self.toast("Installed: LAN Command Chat is now in the Start menu and on your desktop.", ToastKind::Ok),
                Err(e) => self.toast(format!("Couldn't install: {e}"), ToastKind::Warn),
            }
        }
        if keep_awake != self.settings.keep_awake_min {
            // Applies at once (not part of the Save / Cancel draft).
            self.settings.keep_awake_min = keep_awake;
            let _ = self.store.save_settings(&self.settings);
        }
        if save {
            self.save_settings_draft(ctx);
        } else if cancel || r.should_close() {
            self.settings_draft = None;
        }
    }

    fn draw_netcheck(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame, actions: &mut Vec<Action>) {
        let checks = self.checks();
        let running = self.fw_rx.is_some();
        let port = self.settings.port;
        let mut close = false;
        let mut again = false;
        let r = egui::Modal::new(Id::unique("netcheck")).frame(frame).show(ctx, |ui| {
            ui.set_width(dialog_width(ctx, 600.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new("Network check").family(bold_family()).size(20.0));
                if running {
                    ui.add(egui::Spinner::new().color(pal.accent));
                    ui.label(RichText::new("Checking Windows Firewall…").size(12.5).color(pal.muted));
                }
            });
            ui.label(RichText::new("Finds the usual reasons computers can't see or reach each other.").color(pal.muted));
            ui.add_space(10.0);
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for c in &checks {
                    let (icon, color) = match c.severity {
                        Severity::Ok => ("✔", pal.ok),
                        Severity::Info => ("ℹ", pal.accent),
                        Severity::Warning => ("⚠", pal.warn),
                        Severity::Problem => ("⛔", pal.danger),
                    };
                    egui::Frame::new()
                        .fill(pal.surface)
                        .stroke(Stroke::new(1.0, if c.severity >= Severity::Warning { color.gamma_multiply(0.5) } else { pal.border }))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(dialog_width(ctx, 600.0) - 30.0);
                            ui.horizontal_top(|ui| {
                                ui.label(RichText::new(icon).size(17.0).color(color));
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(&c.title).family(bold_family()).size(14.0));
                                    ui.add(egui::Label::new(RichText::new(&c.detail).size(13.0).color(pal.muted)).wrap());
                                    if let Some(f) = c.fix
                                        && widgets::primary_button(ui, pal, &format!("  {}  ", f.label())).clicked()
                                    {
                                        actions.push(Action::Fix(f));
                                    }
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "LAN Command Chat uses UDP port {DISCOVERY_PORT} to find PCs and TCP port {port} for messages. Nothing leaves your local network."
                ))
                .size(12.0)
                .color(pal.muted),
            );
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary_button(ui, pal, "   Close   ").clicked() {
                    close = true;
                }
                if ui.add_enabled(!running, egui::Button::new("Check again").min_size(vec2(0.0, 30.0))).clicked() {
                    again = true;
                }
            });
        });
        if again {
            self.fw = None;
            self.start_firewall_query();
            if let Some(d) = self.net.as_ref().and_then(|n| n.discovery.as_ref()) {
                d.announce_now();
            }
        }
        if close || r.should_close() {
            self.netcheck_open = false;
        }
    }

    fn draw_add_peer(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let mut close = false;
        let mut find = false;
        let mut open_apk = false;
        let r = egui::Modal::new(Id::unique("add-peer")).frame(frame).show(ctx, |ui| {
            let Some((text, err)) = self.add_peer.as_mut() else { return };
            ui.set_width(dialog_width(ctx, 430.0));
            ui.label(RichText::new("Add a PC by address").family(bold_family()).size(19.0));
            ui.add(
                egui::Label::new(
                    RichText::new("Use this when a computer doesn't appear by itself (some networks block discovery). Type its IP address, for example 192.168.1.25.")
                        .color(pal.muted),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            let resp = ui.add(egui::TextEdit::singleline(text).hint_text("192.168.1.25").desired_width(240.0));
            resp.request_focus();
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                find = true;
            }
            if let Some(e) = err {
                ui.label(RichText::new(e.as_str()).color(pal.danger));
            }
            ui.add_space(6.0);
            if cfg!(windows) && ui.link("Phone? Get the Android app").clicked() {
                open_apk = true;
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary_button(ui, pal, "  Find PC  ").clicked() {
                    find = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 30.0))).clicked() {
                    close = true;
                }
            });
        });
        if find {
            let text = self.add_peer.as_ref().map(|(t, _)| t.trim().to_string()).unwrap_or_default();
            match text.parse::<IpAddr>() {
                Ok(ip) => {
                    // Typing the address of a removed PC brings it back.
                    self.unhide_ip = Some(ip);
                    if let Some(d) = self.net.as_ref().and_then(|n| n.discovery.as_ref()) {
                        d.probe(ip);
                    }
                    self.toast(format!("Asked {ip}. It appears in the list if LAN Command Chat is open there."), ToastKind::Info);
                    close = true;
                }
                Err(_) => {
                    if let Some((_, e)) = &mut self.add_peer {
                        *e = Some("That doesn't look like an IP address (example: 192.168.1.25).".into());
                    }
                }
            }
        }
        if open_apk {
            self.add_peer = None;
            self.open_apk_dialog();
        } else if close || r.should_close() {
            self.add_peer = None;
        }
    }

    fn draw_verify(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some(pid) = self.verify.clone() else { return };
        let Some(peer) = self.peer(&pid).cloned() else {
            self.verify = None;
            return;
        };
        let mine = self.identity.public.clone();
        let (mut close, mut mark, mut accept) = (false, false, false);
        let r = egui::Modal::new(Id::unique("verify")).frame(frame).show(ctx, |ui| {
            ui.set_width(dialog_width(ctx, 490.0));
            if let Some(new_key) = &peer.mismatch {
                ui.label(
                    RichText::new(format!("⚠  {}'s security key changed", peer.name())).family(bold_family()).size(19.0).color(pal.danger),
                );
                ui.add_space(4.0);
                ui.add(egui::Label::new("This happens when LAN Command Chat was reinstalled on that PC — or when another computer pretends to be it. Messages stay blocked until you decide.").wrap());
                ui.add_space(10.0);
                ui.label(RichText::new("New safety code").color(pal.muted));
                ui.label(RichText::new(safety_code(&mine, new_key)).monospace().size(26.0).color(pal.text));
                ui.add_space(6.0);
                ui.label(RichText::new("Only accept if the person at that PC sees the same code.").color(pal.muted));
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary_button(ui, pal, "  Codes match — accept new key  ").clicked() {
                        accept = true;
                    }
                    if ui.add(egui::Button::new("Keep blocking").min_size(vec2(0.0, 30.0))).clicked() {
                        close = true;
                    }
                });
            } else {
                ui.label(RichText::new(format!("Verify {}", peer.name())).family(bold_family()).size(19.0));
                ui.add_space(4.0);
                ui.add(egui::Label::new("Open this window on both PCs, or read the code to each other. If the codes are the same, your connection is private and nobody is in between.").wrap());
                ui.add_space(12.0);
                let key = peer.key_for_code();
                if key.is_empty() {
                    ui.label(RichText::new("No safety code yet — it appears once the PCs have seen each other.").color(pal.muted));
                } else {
                    ui.label(RichText::new("Safety code").color(pal.muted));
                    ui.label(RichText::new(safety_code(&mine, key)).monospace().size(28.0).color(pal.text));
                    ui.label(RichText::new(format!("Their key: {}", fingerprint(key))).size(12.0).color(pal.muted));
                }
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !key.is_empty() && !peer.rec.verified && widgets::primary_button(ui, pal, "  Codes match — mark verified  ").clicked() {
                        mark = true;
                    }
                    let label = if peer.rec.verified { "Close" } else { "Not now" };
                    if ui.add(egui::Button::new(label).min_size(vec2(0.0, 30.0))).clicked() {
                        close = true;
                    }
                });
            }
        });
        if accept && let Some(new_key) = peer.mismatch.clone() {
            if let Some(net) = &self.net {
                net.trust.lock().unwrap().insert(pid.clone(), new_key.clone());
            }
            if let Some(p) = self.peer_mut(&pid) {
                p.rec.key = new_key;
                p.rec.verified = true;
                p.mismatch = None;
            }
            self.save_peer(&pid);
            self.toast("New key accepted. Messages can flow again.", ToastKind::Ok);
            close = true;
        }
        if mark {
            let key = peer.key_for_code().to_vec();
            if let Some(net) = &self.net {
                net.trust.lock().unwrap().entry(pid.clone()).or_insert(key.clone());
            }
            if let Some(p) = self.peer_mut(&pid) {
                if p.rec.key.is_empty() {
                    p.rec.key = key;
                }
                p.rec.verified = true;
            }
            self.save_peer(&pid);
            self.toast(format!("{} is verified", peer.name()), ToastKind::Ok);
            close = true;
        }
        if close || r.should_close() {
            self.verify = None;
        }
    }

    fn draw_confirm_clear(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some(pid) = self.confirm_clear.clone() else { return };
        let name = self.peer(&pid).map(|p| p.name().to_string()).unwrap_or_default();
        let (mut close, mut clear) = (false, false);
        let r = egui::Modal::new(Id::unique("clear")).frame(frame).show(ctx, |ui| {
            ui.set_width(dialog_width(ctx, 400.0));
            ui.label(RichText::new("Clear conversation history?").family(bold_family()).size(18.0));
            ui.add(egui::Label::new(format!("All messages and screenshots with {name} will be deleted from this PC. This can't be undone.")).wrap());
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(RichText::new("Delete history").color(Color32::WHITE)).fill(pal.danger).min_size(vec2(0.0, 30.0)))
                    .clicked()
                {
                    clear = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 30.0))).clicked() {
                    close = true;
                }
            });
        });
        if clear {
            let _ = self.store.clear_conversation(&pid);
            self.convs.remove(&pid);
            self.toast("History cleared", ToastKind::Ok);
            close = true;
        }
        if close || r.should_close() {
            self.confirm_clear = None;
        }
    }

    fn draw_crop(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let screen = ctx.content_rect();
        let mut attach: Option<RgbaImage> = None;
        let (mut cancel, mut retake) = (false, false);
        let r = egui::Modal::new(Id::unique("crop")).frame(frame).show(ctx, |ui| {
            let Some(st) = self.crop.as_mut() else { return };
            let max = vec2(screen.width() * 0.86, screen.height() * 0.64);
            ui.set_width(max.x);
            ui.label(RichText::new("Screenshot").family(bold_family()).size(19.0));
            ui.label(RichText::new("Drag over the picture to send only part of it, or attach the whole screen.").color(pal.muted));
            ui.add_space(8.0);
            let ts = st.tex.size_vec2();
            let k = (max.x / ts.x).min(max.y / ts.y).min(1.0);
            let size = ts * k;
            ui.horizontal(|ui| {
                ui.add_space(((max.x - size.x) / 2.0).max(0.0));
                let (rect, resp) = ui.allocate_exact_size(size, Sense::drag());
                ui.painter().image(st.tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                let to_norm = |p: Pos2| {
                    Pos2::new(((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0), ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0))
                };
                if resp.drag_started()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    st.drag_start = Some(to_norm(p));
                    st.sel = None;
                }
                if resp.dragged()
                    && let (Some(s), Some(p)) = (st.drag_start, resp.interact_pointer_pos())
                {
                    st.sel = Some(Rect::from_two_pos(s, to_norm(p)));
                }
                let resp = resp.on_hover_cursor(egui::CursorIcon::Crosshair);
                let _ = resp;
                if let Some(sel) = st.sel {
                    let sr = Rect::from_min_max(
                        rect.min + vec2(sel.min.x * rect.width(), sel.min.y * rect.height()),
                        rect.min + vec2(sel.max.x * rect.width(), sel.max.y * rect.height()),
                    );
                    let dim = Color32::from_black_alpha(140);
                    let p = ui.painter();
                    p.rect_filled(Rect::from_min_max(rect.min, Pos2::new(rect.max.x, sr.min.y)), 0.0, dim);
                    p.rect_filled(Rect::from_min_max(Pos2::new(rect.min.x, sr.max.y), rect.max), 0.0, dim);
                    p.rect_filled(Rect::from_min_max(Pos2::new(rect.min.x, sr.min.y), Pos2::new(sr.min.x, sr.max.y)), 0.0, dim);
                    p.rect_filled(Rect::from_min_max(Pos2::new(sr.max.x, sr.min.y), Pos2::new(rect.max.x, sr.max.y)), 0.0, dim);
                    p.rect_stroke(sr, 0.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Outside);
                }
            });
            ui.add_space(10.0);
            let (fw, fh) = (st.full.width(), st.full.height());
            let sel_px = st.sel.map(|s| {
                let x = ((s.min.x * fw as f32) as u32).min(fw.saturating_sub(1));
                let y = ((s.min.y * fh as f32) as u32).min(fh.saturating_sub(1));
                let w = ((s.width() * fw as f32) as u32).min(fw - x);
                let h = ((s.height() * fh as f32) as u32).min(fh - y);
                (x, y, w, h)
            });
            let valid = sel_px.filter(|(_, _, w, h)| *w > 8 && *h > 8);
            ui.horizontal(|ui| {
                let info = match valid {
                    Some((_, _, w, h)) => format!("Selection: {w}×{h}"),
                    None => format!("Whole screen: {fw}×{fh}"),
                };
                ui.label(RichText::new(info).color(pal.muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some((x, y, w, h)) = valid {
                        if widgets::primary_button(ui, pal, "  Attach selection  ").clicked() {
                            attach = Some(image::imageops::crop_imm(&st.full, x, y, w, h).to_image());
                        }
                        if ui.add(egui::Button::new("Attach whole screen").min_size(vec2(0.0, 30.0))).clicked() {
                            attach = Some(st.full.clone());
                        }
                    } else if widgets::primary_button(ui, pal, "  Attach whole screen  ").clicked() {
                        attach = Some(st.full.clone());
                    }
                    if ui.add(egui::Button::new("Retake").min_size(vec2(0.0, 30.0))).clicked() {
                        retake = true;
                    }
                    if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 30.0))).clicked() {
                        cancel = true;
                    }
                });
            });
        });
        if let Some(img) = attach {
            self.crop = None;
            self.attach_rgba(img, "Screenshot");
        } else if retake {
            self.crop = None;
            self.start_capture(ctx);
        } else if cancel || (r.should_close() && !ctx.input(|i| i.pointer.any_down())) {
            self.crop = None;
        }
    }

    fn draw_viewer(&mut self, ctx: &egui::Context, pal: &Palette, actions: &mut Vec<Action>) {
        let Some(v) = &self.viewer else { return };
        let file = v.file.clone();
        let actual = v.actual_size;
        let screen = ctx.content_rect();
        let (mut close, mut toggle) = (false, false);
        let tex = self.texture(ctx, &file, FULL_MAX);
        let r = egui::Modal::new(Id::unique("viewer"))
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(0x0b, 0x0d, 0x10))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(14)),
            )
            .backdrop_color(Color32::from_black_alpha(200))
            .show(ctx, |ui| {
                let max = vec2(screen.width() * 0.92, screen.height() * 0.80);
                ui.set_width(max.x);
                ui.horizontal(|ui| {
                    let dark_btn = |ui: &mut Ui, t: &str| {
                        ui.add(
                            egui::Button::new(RichText::new(t).color(Color32::WHITE))
                                .fill(Color32::from_rgb(0x22, 0x28, 0x31))
                                .min_size(vec2(0.0, 30.0)),
                        )
                    };
                    if dark_btn(ui, if actual { "Fit to window" } else { "Actual size (100%)" }).clicked() {
                        toggle = true;
                    }
                    if !cfg!(target_os = "android") && dark_btn(ui, "📋 Copy").clicked() {
                        actions.push(Action::CopyImage(file.clone()));
                    }
                    if dark_btn(ui, "💾 Save…").clicked() {
                        actions.push(Action::SaveImage(file.clone()));
                    }
                    if !cfg!(target_os = "android") && dark_btn(ui, "Open in Photos").clicked() {
                        actions.push(Action::OpenExternal(file.clone()));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if dark_btn(ui, "✕ Close").clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(8.0);
                match &tex {
                    Some(Ok(t)) => {
                        let ts = t.size_vec2();
                        if actual {
                            egui::ScrollArea::both().max_height(max.y).max_width(max.x).show(ui, |ui| {
                                let ppp = ui.ctx().pixels_per_point();
                                ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(t)).fit_to_exact_size(ts / ppp));
                            });
                        } else {
                            let k = (max.x / ts.x).min(max.y / ts.y).min(1.0);
                            ui.vertical_centered(|ui| {
                                let r = ui.add(
                                    egui::Image::from_texture(egui::load::SizedTexture::from_handle(t))
                                        .fit_to_exact_size(ts * k)
                                        .sense(Sense::click()),
                                );
                                if r.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
                                    toggle = true;
                                }
                            });
                        }
                    }
                    Some(Err(())) => {
                        ui.label(RichText::new("This image is no longer in the history folder.").color(pal.muted));
                    }
                    None => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(100.0);
                            ui.add(egui::Spinner::new().size(32.0).color(pal.accent));
                            ui.add_space(100.0);
                        });
                    }
                }
            });
        if toggle && let Some(v) = &mut self.viewer {
            v.actual_size = !v.actual_size;
        }
        if close || r.should_close() {
            self.viewer = None;
        }
    }

    pub(super) fn draw_toasts(&mut self, ctx: &egui::Context, pal: &Palette) {
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_millis(4200));
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        egui::Area::new(Id::unique("toasts"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -130.0))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                for t in &self.toasts {
                    let accent = match t.kind {
                        ToastKind::Ok => pal.ok,
                        ToastKind::Warn => pal.warn,
                        ToastKind::Info => pal.accent,
                    };
                    egui::Frame::new()
                        .fill(if pal.dark { Color32::from_rgb(0x28, 0x2f, 0x3a) } else { Color32::from_rgb(0x1f, 0x29, 0x37) })
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(14, 9))
                        .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(70) })
                        .show(ui, |ui| {
                            ui.set_max_width(dialog_width(ctx, 540.0));
                            ui.horizontal(|ui| {
                                widgets::dot(ui, accent, 4.0);
                                ui.add(egui::Label::new(RichText::new(&t.text).color(Color32::WHITE).size(13.5)).wrap());
                            });
                        });
                    ui.add_space(6.0);
                }
            });
    }

    pub(super) fn draw_drop_overlay(&self, ctx: &egui::Context, pal: &Palette) {
        if !ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            return;
        }
        // The mouse doesn't send events during a drag from Explorer: keep looking where it is.
        ctx.request_repaint_after(Duration::from_millis(50));
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("drop-overlay")));
        let r = ctx.content_rect();
        let dim = Color32::from_black_alpha(150);
        let target = self.drop_row(ctx);
        if let Some((_, row)) = &target {
            // Everything dimmed except the device row under the mouse, which gets the accent.
            let c = row.shrink2(vec2(8.0, 2.0));
            for part in [
                Rect::from_min_max(r.min, Pos2::new(r.max.x, c.top())),
                Rect::from_min_max(Pos2::new(r.min.x, c.bottom()), r.max),
                Rect::from_min_max(Pos2::new(r.min.x, c.top()), Pos2::new(c.left(), c.bottom())),
                Rect::from_min_max(Pos2::new(c.right(), c.top()), Pos2::new(r.max.x, c.bottom())),
            ] {
                painter.rect_filled(part, 0.0, dim);
            }
            painter.rect_filled(c, 9.0, pal.accent.gamma_multiply(0.15));
            painter.rect_stroke(c, 9.0, Stroke::new(2.5, pal.accent), egui::StrokeKind::Inside);
        } else {
            painter.rect_filled(r, 0.0, dim);
            painter.rect_stroke(r.shrink(40.0), 18.0, Stroke::new(3.0, pal.accent), egui::StrokeKind::Inside);
        }
        let text = match &target {
            Some((id, _)) => format!("Drop to send to {}", self.peer(id).map(|p| p.name()).unwrap_or("this device")),
            None if self.active.is_some() || self.multi => "Drop the image to attach it".to_string(),
            None => "Open a conversation first".to_string(),
        };
        painter.text(r.center(), Align2::CENTER_CENTER, text, FontId::new(26.0, bold_family()), Color32::WHITE);
    }
}

/// Dialog width that fits small (phone) screens.
fn dialog_width(ctx: &egui::Context, wanted: f32) -> f32 {
    wanted.min(ctx.content_rect().width() - 56.0).max(200.0)
}

/// "Get the Android app": the QR code and link to download the APK over the LAN.
pub(super) struct ApkDialog {
    token: String,
    addrs: Vec<std::net::Ipv4Addr>,
    ip: Option<std::net::Ipv4Addr>,
    path: Option<PathBuf>,
    qr: Option<TextureHandle>,
    qr_url: String,
}

impl Drop for ApkDialog {
    fn drop(&mut self) {
        lancc::apkshare::close();
    }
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

impl App {
    pub(super) fn open_apk_dialog(&mut self) {
        self.apk_dialog = None;
        let mut addrs: Vec<std::net::Ipv4Addr> = Vec::new();
        for (_, ip, _) in lancc::discovery::local_ipv4() {
            if !addrs.contains(&ip) {
                addrs.push(ip);
            }
        }
        let path = platform::current_exe()
            .parent()
            .map(|d| d.join(lancc::apkshare::LOCAL_APK_NAME))
            .filter(|p| p.is_file());
        let token = lancc::apkshare::begin(path.clone(), lancc::apkshare::SHARE_TTL);
        self.apk_dialog = Some(ApkDialog {
            token,
            ip: addrs.first().copied(),
            addrs,
            path,
            qr: None,
            qr_url: String::new(),
        });
    }

    fn draw_apk_dialog(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let port = self.settings.port;
        let mut close = false;
        let mut choose = false;
        // Refresh the download counter and the expiry notice while the dialog is open.
        ctx.request_repaint_after(Duration::from_millis(500));
        let r = {
            let Some(d) = self.apk_dialog.as_mut() else { return };
            egui::Modal::new(Id::unique("apk-share")).frame(frame).show(ctx, |ui| {
                ui.set_width(dialog_width(ctx, 430.0));
                ui.label(RichText::new("Get the Android app").family(bold_family()).size(19.0));
                ui.add_space(8.0);
                let small = |t: &str| RichText::new(t.to_string()).size(12.5).color(pal.muted);
                if d.path.is_none() {
                    ui.add(egui::Label::new(small("The Android app is not included in this copy.")).wrap());
                    ui.add_space(8.0);
                    if ui.button("Choose APK file…").clicked() {
                        choose = true;
                    }
                } else if lancc::apkshare::expired() {
                    ui.add(egui::Label::new(small("This link has expired. Close this window and open it again for a new code.")).wrap());
                } else if let Some(ip) = d.ip {
                    let url = lancc::apkshare::url(&ip.to_string(), port, &d.token);
                    if d.qr_url != url {
                        d.qr_url = url.clone();
                        d.qr = qr_image(&url)
                            .map(|img| ui.ctx().load_texture(format!("apk-qr-{url}"), img, egui::TextureOptions::NEAREST));
                    }
                    ui.vertical_centered(|ui| {
                        if let Some(t) = &d.qr {
                            ui.add(egui::Image::new((t.id(), vec2(260.0, 260.0))));
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Label::new(RichText::new(&url).monospace().size(12.0)).selectable(true));
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(url.clone());
                        }
                    });
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(small(
                            "Scan with the phone camera. The phone must be on the same Wi-Fi. When Android asks, allow installing apps from your browser.",
                        ))
                        .wrap(),
                    );
                    if d.addrs.len() > 1 {
                        let addrs = d.addrs.clone();
                        let mut picked = d.ip;
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(small("Network address"));
                            egui::ComboBox::from_id_salt("apk-share-ip")
                                .selected_text(d.ip.map(|i| i.to_string()).unwrap_or_default())
                                .show_ui(ui, |ui| {
                                    for ip in addrs {
                                        ui.selectable_value(&mut picked, Some(ip), ip.to_string());
                                    }
                                });
                        });
                        d.ip = picked;
                    }
                    let n = lancc::apkshare::downloads();
                    if n > 0 {
                        ui.add_space(6.0);
                        ui.label(RichText::new(if n == 1 { "Downloaded 1 time".to_string() } else { format!("Downloaded {n} times") }).size(12.5).color(pal.ok));
                    }
                } else {
                    ui.add(egui::Label::new(small("This PC isn't connected to a network.")).wrap());
                }
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new("Close").min_size(vec2(0.0, 30.0))).clicked() {
                        close = true;
                    }
                });
            })
        };
        if choose {
            #[cfg(not(target_os = "android"))]
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Choose the Android app (APK)")
                .add_filter("Android app", &["apk"])
                .pick_file()
            {
                lancc::apkshare::set_path(path.clone());
                if let Some(d) = self.apk_dialog.as_mut() {
                    d.path = Some(path);
                }
            }
        }
        if close || r.should_close() {
            self.apk_dialog = None;
        }
    }
}

/// Folder picker (desktop only).
fn pick_folder() -> Option<std::path::PathBuf> {
    #[cfg(not(target_os = "android"))]
    {
        rfd::FileDialog::new().pick_folder()
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

/// Settings › Home bot: Home Assistant address, token, language and a connection test.
fn home_bot_section(ui: &mut Ui, ctx: &egui::Context, d: &mut SettingsDraft, pal: &Palette, field_w: f32) {
    // A finished connection test?
    if let Some(rx) = &d.home_test_rx
        && let Ok(r) = rx.try_recv()
    {
        d.home_test_result = Some(r);
        d.home_test_rx = None;
    }
    ui.checkbox(&mut d.home_enabled, "Use the home bot (a \"🏠 Home\" chat)");
    if d.home_enabled {
        let small = |t: &str| RichText::new(t.to_string()).size(12.5).color(pal.muted);
        ui.label(small("Home Assistant address"));
        ui.add(
            egui::TextEdit::singleline(&mut d.home_url)
                .hint_text("http://homeassistant.local:8123")
                .desired_width(field_w)
                .margin(Margin::symmetric(8, 6)),
        );
        ui.label(small("Access token (Home Assistant › Profile › Security › Long-lived access tokens)"));
        ui.add(
            egui::TextEdit::singleline(&mut d.home_token)
                .password(true)
                .hint_text("Paste the token here")
                .desired_width(field_w)
                .margin(Margin::symmetric(8, 6)),
        );
        ui.label(small("Language (optional: it, en…; empty = Home Assistant's own)"));
        ui.add(egui::TextEdit::singleline(&mut d.home_language).hint_text("it").desired_width(90.0).margin(Margin::symmetric(8, 6)));
        ui.horizontal(|ui| {
            let running = d.home_test_rx.is_some();
            if ui.add_enabled(!running, egui::Button::new("Test connection")).clicked() {
                let cfg = lancc::homebot::HomeBotConfig {
                    url: d.home_url.clone(),
                    token: d.home_token.clone(),
                    language: d.home_language.clone(),
                };
                let (tx, rx) = unbounded();
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(lancc::homebot::check(&cfg).map_err(|e| e.friendly()));
                    c.request_repaint();
                });
                d.home_test_rx = Some(rx);
                d.home_test_result = None;
            }
            if running {
                ui.add(egui::Spinner::new().color(pal.accent));
            }
        });
        match &d.home_test_result {
            Some(Ok(m)) => {
                ui.add(egui::Label::new(RichText::new(format!("✔ {m}")).size(12.5).color(pal.ok)).wrap());
            }
            Some(Err(e)) => {
                ui.add(egui::Label::new(RichText::new(format!("⚠ {e}")).size(12.5).color(pal.danger)).wrap());
            }
            None => {}
        }
    }
    ui.add(
        egui::Label::new(
            RichText::new("Write commands for your home in a chat. Alexa and Google Home can't take typed commands without the internet, so the bot uses Home Assistant on your network, which controls the same lights, plugs and thermostats. Nothing leaves your network.")
                .size(12.0)
                .color(pal.muted),
        )
        .wrap(),
    );
}
