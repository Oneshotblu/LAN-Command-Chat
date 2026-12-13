//! The Command-mode box as a side panel: docked at the right of the conversation, or detached
//! into its own window (and docked back). Also the Send button (neutral, coloured on hover) and
//! the Command-mode formatting tools, shared with the message box at the bottom.

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Modifiers, RichText, Sense, vec2};
use super::textmenu::EditOp;

/// The Send button: neutral like the other buttons, accent colour only while the mouse is on it
/// (or it's being pressed). Greyed out when there's nobody to send to.
pub(super) fn send_button(ui: &mut Ui, pal: &Palette, label: &str, size: egui::Vec2, enabled: bool, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let hot = enabled && (resp.hovered() || resp.is_pointer_button_down_on());
    let (fill, stroke, text) = if hot {
        (pal.accent, Stroke::NONE, pal.on_accent)
    } else if enabled {
        (pal.surface, Stroke::new(1.0, pal.border), pal.text)
    } else {
        (pal.surface, Stroke::new(1.0, pal.border), pal.muted)
    };
    let painter = ui.painter();
    painter.rect(rect, CornerRadius::same(10), fill, stroke, egui::StrokeKind::Inside);
    painter.text(rect.center(), Align2::CENTER_CENTER, label, FontId::new(14.5, bold_family()), text);
    let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.on_hover_text(tip).clicked()
}

impl App {
    /// Is the Command-mode box shown as a side panel / its own window right now?
    pub(super) fn side_editor_active(&self) -> bool {
        !self.mobile
            && self.settings.cmd_side
            && self.composer.command_mode
            && !self.multi
            && !self.active.as_deref().is_some_and(super::homebot::is_bot)
    }

    /// Command-mode tools: code formatting, characters missing on the Italian keyboard, and
    /// indent / outdent / comment for the selected lines.
    pub(super) fn command_tools(ui: &mut Ui, actions: &mut Vec<Action>) {
        let tb = |ui: &mut Ui, label: RichText, tip: &str| {
            ui.add(egui::Button::new(label).frame(false).min_size(vec2(30.0, 28.0))).on_hover_text(tip).clicked()
        };
        if tb(ui, RichText::new("`c`").monospace(), "Inline code") {
            actions.push(Action::Format("`", "`"));
        }
        if tb(ui, RichText::new("```").monospace(), "Code block inside the message (text around it stays normal text)") {
            actions.push(Action::Format("```\n", "\n```"));
        }
        ui.separator();
        for (label, before, after, tip) in [
            ("{ }", "{", "}", "Curly braces { } (around the selection)"),
            ("[ ]", "[", "]", "Square brackets [ ] (around the selection)"),
            ("~", "~", "", "Tilde ~"),
            ("`", "`", "", "Backtick ` (PowerShell's escape character)"),
        ] {
            if tb(ui, RichText::new(label).monospace().size(14.0), tip) {
                actions.push(Action::Format(before, after));
            }
        }
        ui.separator();
        if tb(ui, RichText::new("⇥").size(15.0), "Indent the selected lines (Tab also indents)") {
            actions.push(Action::ComposerEdit(EditOp::Indent));
        }
        if tb(ui, RichText::new("⇤").size(15.0), "Outdent the selected lines (Shift+Tab)") {
            actions.push(Action::ComposerEdit(EditOp::Outdent));
        }
        if tb(ui, RichText::new("#").monospace().size(14.0), "Comment / uncomment the selected lines") {
            actions.push(Action::ComposerEdit(EditOp::Comment));
        }
    }

    /// The side panel, or (when detached) its own window. Call before the conversation's
    /// bottom panel and messages.
    pub(super) fn draw_side_editor(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>, targets: &[String]) {
        if !self.side_editor_active() {
            return;
        }
        if !self.settings.cmd_detached {
            egui::Panel::right("command-side")
                .resizable(true)
                .default_size(480.0)
                .size_range(320.0..=1000.0)
                .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin::same(12)))
                .show(ui, |ui| {
                    let r = ui.max_rect();
                    ui.painter().vline(r.left() - 12.0, r.y_range(), Stroke::new(1.0, pal.border));
                    self.draw_command_editor(ui, pal, actions, targets, false);
                });
            return;
        }
        // Detached: a window of its own (closing it docks the box back).
        let ctx = ui.ctx().clone();
        let builder = egui::ViewportBuilder::default()
            .with_title("Command · LAN Command Chat")
            .with_inner_size([560.0, 680.0])
            .with_min_inner_size([360.0, 300.0])
            .with_icon(crate::ui::theme::app_icon());
        let pal = *pal;
        let mut dock = false;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("lancc-command-editor"), builder, |ui, _| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin::same(12)))
                .show(ui, |ui| self.draw_command_editor(ui, &pal, actions, targets, true));
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                dock = true;
            }
        });
        if dock {
            self.set_detached(false);
        }
    }

    fn set_detached(&mut self, detached: bool) {
        self.settings.cmd_detached = detached;
        let _ = self.store.save_settings(&self.settings);
    }

    fn draw_command_editor(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>, targets: &[String], detached: bool) {
        let ctx = ui.ctx().clone();
        // Header: title, who it goes to, dock/detach and close.
        ui.horizontal(|ui| {
            ui.label(RichText::new("</>  Command").family(bold_family()).size(16.0));
            if let Some(t) = targets.first() {
                ui.label(RichText::new(format!("for {t}")).size(12.5).color(pal.muted));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("✕").on_hover_text("Close the command box (back to the message box)").clicked() {
                    self.composer.command_mode = false;
                    self.focus_composer = true;
                }
                let (label, tip) = if detached {
                    ("⇤ Dock", "Put the command box back at the side of the chat")
                } else {
                    ("⧉ Detach", "Open the command box in its own window")
                };
                if ui.button(label).on_hover_text(tip).clicked() {
                    self.set_detached(!detached);
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            Self::command_tools(ui, actions);
            ui.separator();
            if ui
                .add(egui::Button::new("📎 File…").frame(false).min_size(vec2(30.0, 28.0)))
                .on_hover_text("Send any file: pictures, APK, EXE, ZIP, PDF…")
                .clicked()
            {
                actions.push(Action::PickFile);
            }
        });
        ui.add_space(4.0);

        // Enter adds a line with the same indentation; only Send sends.
        let focused = ctx.memory(|m| m.has_focus(composer_id()));
        if focused && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            actions.push(Action::ComposerEdit(EditOp::NewLine));
        }

        let send_h = 44.0;
        let box_h = (ui.available_height() - send_h - 34.0).max(80.0);
        let w = ui.available_width();
        let input_bg = if pal.dark { Color32::from_rgb(0x0f, 0x13, 0x18) } else { Color32::from_rgb(0xf8, 0xf9, 0xfb) };
        let dark = pal.dark;
        let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut job = widgets::highlight_job(buf.as_str(), None, dark, 14.0);
            job.wrap.max_width = wrap_width;
            ui.ctx().fonts_mut(|f| f.layout_job(job))
        };
        let has_text = !self.composer.text.is_empty();
        let hint = match targets.first() {
            Some(t) => format!("Paste or type a command for {t}…"),
            None => "Choose a computer first…".to_string(),
        };
        let mut menu_actions: Vec<Action> = Vec::new();
        egui::Frame::new()
            .fill(input_bg)
            .stroke(Stroke::new(1.0, if focused { pal.accent.gamma_multiply(0.8) } else { pal.border }))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(4, 2))
            .show(ui, |ui| {
                ui.set_width(w - 10.0);
                egui::ScrollArea::both().id_salt("command-side-scroll").max_height(box_h).min_scrolled_height(box_h).show(ui, |ui| {
                    let line_h = ui.text_style_height(&egui::TextStyle::Monospace).max(1.0);
                    let rows = (((box_h - 12.0) / line_h).floor() as usize).max(3);
                    let te = egui::TextEdit::multiline(&mut self.composer.text)
                        .id(composer_id())
                        .hint_text(hint)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(rows)
                        .desired_width(w - 20.0)
                        .frame(egui::Frame::NONE)
                        .margin(Margin::symmetric(8, 6))
                        .lock_focus(true)
                        .layouter(&mut layouter);
                    // Keep the selection on right-click (see the message box).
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
                    r.context_menu(|ui| App::composer_menu(ui, &mut menu_actions, has_text));
                });
            });
        actions.extend(menu_actions);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Enter new line · Tab indent · click Send to send").size(11.5).color(pal.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enabled = !targets.is_empty();
                if send_button(ui, pal, "Send  ➤", vec2(150.0, send_h), enabled, "Send the command") {
                    actions.push(Action::Send { command: false });
                }
            });
        });
    }

    /// The bottom bar while the command box is at the side: where it is, and the way back.
    pub(super) fn draw_side_editor_bar(&mut self, ui: &mut Ui, pal: &Palette) {
        ui.horizontal(|ui| {
            let where_ = if self.settings.cmd_detached { "in its own window" } else { "on the right" };
            ui.label(RichText::new(format!("</>  The command box is open {where_}.")).color(pal.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b = egui::Button::new(RichText::new("</>  Command mode").size(13.0).monospace().color(pal.on_accent))
                    .fill(pal.accent)
                    .stroke(Stroke::new(1.0, pal.accent))
                    .corner_radius(CornerRadius::same(17))
                    .min_size(vec2(150.0, super::view::TOP_H));
                if ui.add(b).on_hover_text("Back to the message box").clicked() {
                    self.composer.command_mode = false;
                    self.focus_composer = true;
                }
            });
        });
    }
}
