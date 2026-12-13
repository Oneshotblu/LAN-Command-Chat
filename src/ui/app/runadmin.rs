//! "⚡ Run as admin" on received commands: confirm, then hand the command to the
//! administrator PowerShell (opened once; later commands wait their turn there).

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Color32, CornerRadius, FontId, Layout, RichText, vec2};
use lancc::admin_shell::{AdminShell, Outcome};

impl App {
    /// A "Run as admin" click on a received command.
    pub(super) fn request_run_admin(&mut self, command: String, peer_id: String) {
        if !cfg!(windows) {
            return;
        }
        if command.trim().is_empty() {
            return;
        }
        if self.trusted_run.contains(&peer_id) {
            self.run_admin_now(&command, &peer_id);
        } else {
            self.confirm_run = Some((command, peer_id, false));
        }
    }

    fn run_admin_now(&mut self, command: &str, peer_id: &str) {
        let name = self.peer(peer_id).map(|p| p.name().to_string()).unwrap_or_else(|| "another computer".into());
        if self.opts.demo {
            self.toast("Demo mode: the command would now run in the administrator PowerShell.", ToastKind::Info);
            return;
        }
        let shell = self.admin_shell.get_or_insert_with(AdminShell::default);
        match shell.run(&name, command) {
            Ok(Outcome::Queued) => self.toast(
                "Sent to the administrator PowerShell. It runs as soon as any command still running there finishes.",
                ToastKind::Ok,
            ),
            Ok(Outcome::Started) => self.toast(
                "Opening PowerShell as administrator: approve the Windows prompt. The command runs as soon as it opens.",
                ToastKind::Info,
            ),
            Err(e) => self.toast(e.to_string(), ToastKind::Warn),
        }
    }

    /// "Run this command as administrator?" — shows the sender and the exact command.
    pub(super) fn draw_confirm_run(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some((command, peer_id, mut trust)) = self.confirm_run.clone() else { return };
        let (name, verified) = self
            .peer(&peer_id)
            .map(|p| (p.name().to_string(), p.rec.verified))
            .unwrap_or_else(|| ("another computer".into(), false));
        let width = (ctx.content_rect().width() - 56.0).clamp(240.0, 560.0);
        let (mut run, mut copy, mut close) = (false, false, false);
        let r = egui::Modal::new(Id::unique("confirm-run")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            ui.label(RichText::new("⚡ Run as administrator?").family(bold_family()).size(19.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("From {name}")).color(pal.muted));
                if verified {
                    widgets::pill(ui, "🛡 Verified", pal.ok, pal.ok.gamma_multiply(0.15));
                } else {
                    widgets::pill(ui, "Not verified", pal.warn, pal.warn.gamma_multiply(0.15));
                }
            });
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(pal.code_bg)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(width - 20.0);
                    egui::ScrollArea::both().max_height(220.0).show(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(&command).font(FontId::monospace(13.0)).color(pal.code_text))
                                .extend(),
                        );
                    });
                });
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new("It runs in a PowerShell window opened as administrator, with full control of this PC. Only run commands you understand and expected. If a command is still running there, this one waits its turn.")
                        .size(12.5)
                        .color(pal.muted),
                )
                .wrap(),
            );
            ui.checkbox(&mut trust, format!("Don't ask again for {name} until I close the app"));
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("⚡ Run as administrator").color(Color32::WHITE).family(bold_family()))
                            .fill(Color32::from_rgb(0xc2, 0x41, 0x0c))
                            .corner_radius(CornerRadius::same(7))
                            .min_size(vec2(0.0, 32.0)),
                    )
                    .clicked()
                {
                    run = true;
                }
                if ui.add(egui::Button::new("Copy only").min_size(vec2(0.0, 32.0))).clicked() {
                    copy = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 32.0))).clicked() {
                    close = true;
                }
            });
        });
        if run {
            self.confirm_run = None;
            if trust {
                self.trusted_run.insert(peer_id.clone());
            }
            self.run_admin_now(&command, &peer_id);
        } else if copy {
            self.confirm_run = None;
            ctx.copy_text(command);
            self.toast("Command copied", ToastKind::Ok);
        } else if close || r.should_close() {
            self.confirm_run = None;
        } else {
            self.confirm_run = Some((command, peer_id, trust));
        }
    }
}
