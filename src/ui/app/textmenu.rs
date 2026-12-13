//! Right-click menus in the chat: Cut / Copy / Paste / Select all in the message box, and
//! Copy / Reply / Edit / Delete on messages. Also the Command-mode line tools (indent,
//! outdent, comment) that work on the selected lines of the message box.

use super::*;
use egui::{Align, Color32, Key, Layout, RichText, vec2};
use lancc::highlight::{self, Lang};

/// Remembers the text selected in messages (egui reports it once the selection settles),
/// so a right-click menu can copy it.
pub(super) struct SelectionWatcher(pub Arc<Mutex<String>>);

impl egui::plugin::Plugin for SelectionWatcher {
    fn debug_name(&self) -> &'static str {
        "lancc-selection-watcher"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        for c in &output.platform_output.commands {
            if let egui::OutputCommand::TextSelectionSettled(t) = c
                && let Ok(mut g) = self.0.lock()
            {
                *g = t.clone();
            }
        }
    }
}

/// An open right-click menu on a message.
pub(super) struct MsgMenu {
    id: String,
    pos: Pos2,
    /// The text selected in the messages when the menu opened.
    selection: String,
    opened: u64,
}

/// Something to do to the message box (from its right-click menu or the Command-mode tools).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditOp {
    Cut,
    Copy,
    Paste,
    SelectAll,
    Indent,
    Outdent,
    Comment,
    /// Command mode's Enter: a new line with the same indentation as the current one.
    NewLine,
}

fn byte_at(s: &str, char_index: usize) -> usize {
    s.char_indices().nth(char_index).map(|(i, _)| i).unwrap_or(s.len())
}

/// Text from the system clipboard.
fn clipboard_text() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        super::mobile::clipboard_text()
    }
    #[cfg(not(target_os = "android"))]
    {
        arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok()
    }
}

/// The comment marker for a language (for "comment the selected lines").
fn comment_prefix(lang: Lang) -> &'static str {
    match lang {
        Lang::Batch => "REM ",
        Lang::Sql => "-- ",
        Lang::CLike | Lang::Json => "// ",
        _ => "# ",
    }
}

/// Indent, outdent or comment/uncomment the lines touched by `[a, b)` (char indices).
/// Returns the new text and the char range of the changed lines.
pub(super) fn edit_lines(text: &str, a: usize, b: usize, op: EditOp, prefix: &str) -> (String, usize, usize) {
    let (ba, bb) = (byte_at(text, a), byte_at(text, b.max(a)));
    let start = text[..ba].rfind('\n').map(|i| i + 1).unwrap_or(0);
    // A selection ending right at the start of a line doesn't include that line.
    let end_probe = if bb > ba && text[..bb].ends_with('\n') { bb - 1 } else { bb };
    let end = text[end_probe..].find('\n').map(|i| end_probe + i).unwrap_or(text.len());
    let block = &text[start..end];
    let lines: Vec<&str> = block.split('\n').collect();
    let all_commented = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .all(|l| l.trim_start().starts_with(prefix.trim_end()));
    let changed: Vec<String> = lines
        .iter()
        .map(|l| match op {
            EditOp::Indent => format!("    {l}"),
            EditOp::Outdent => {
                if let Some(rest) = l.strip_prefix('\t') {
                    rest.to_string()
                } else {
                    let n = l.chars().take(4).take_while(|c| *c == ' ').count();
                    l[n..].to_string()
                }
            }
            EditOp::Comment if l.trim().is_empty() => l.to_string(),
            EditOp::Comment => {
                let lead = l.len() - l.trim_start().len();
                let (ind, body) = l.split_at(lead);
                if all_commented {
                    let p = prefix.trim_end();
                    let rest = body.strip_prefix(p).unwrap_or(body);
                    format!("{ind}{}", rest.strip_prefix(' ').unwrap_or(rest))
                } else {
                    format!("{ind}{prefix}{body}")
                }
            }
            _ => l.to_string(),
        })
        .collect();
    let new_block = changed.join("\n");
    let out = format!("{}{}{}", &text[..start], new_block, &text[end..]);
    let ca = text[..start].chars().count();
    let cb = ca + new_block.chars().count();
    (out, ca, cb)
}

impl App {
    /// Apply an edit to the message box at its current selection.
    pub(super) fn composer_op(&mut self, ctx: &egui::Context, op: EditOp) {
        let id = composer_id();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        let n = self.composer.text.chars().count();
        let (a, b) = state
            .cursor
            .char_range()
            .map(|r| {
                let [x, y] = r.sorted_cursors();
                (x.index.0.min(n), y.index.0.min(n))
            })
            .unwrap_or((n, n));
        let text = &mut self.composer.text;
        let (ba, bb) = (byte_at(text, a), byte_at(text, b));
        let (mut sa, mut sb) = (a, b);
        match op {
            EditOp::Copy => {
                if bb > ba {
                    ctx.copy_text(text[ba..bb].to_string());
                }
            }
            EditOp::Cut => {
                if bb > ba {
                    ctx.copy_text(text[ba..bb].to_string());
                    text.replace_range(ba..bb, "");
                    sb = a;
                }
            }
            EditOp::Paste => match clipboard_text().filter(|t| !t.is_empty()) {
                Some(t) => {
                    let t = t.replace("\r\n", "\n");
                    text.replace_range(ba..bb, &t);
                    sa = a + t.chars().count();
                    sb = sa;
                }
                None => {
                    // No text: maybe a picture (a screenshot) is on the clipboard.
                    self.apply_one(ctx, Action::PasteImage);
                    return;
                }
            },
            EditOp::SelectAll => {
                sa = 0;
                sb = n;
            }
            EditOp::NewLine => {
                let line_start = text[..ba].rfind('\n').map(|i| i + 1).unwrap_or(0);
                let indent: String = text[line_start..ba].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
                let insert = format!("\n{indent}");
                text.replace_range(ba..bb, &insert);
                sa = a + insert.chars().count();
                sb = sa;
            }
            EditOp::Indent | EditOp::Outdent | EditOp::Comment => {
                let prefix = comment_prefix(highlight::detect(text, None));
                let (new, ca, cb) = edit_lines(text, a, b, op, prefix);
                *text = new;
                sa = ca;
                sb = cb;
            }
        }
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(sa), egui::text::CCursor::new(sb))));
        state.store(ctx, id);
        self.focus_composer = true;
    }

    /// The message box's own right-click menu.
    pub(super) fn composer_menu(ui: &mut Ui, actions: &mut Vec<Action>, has_text: bool) {
        ui.set_min_width(170.0);
        for (label, op, enabled) in [
            ("✂  Cut", EditOp::Cut, has_text),
            ("📋  Copy", EditOp::Copy, has_text),
            ("📥  Paste", EditOp::Paste, true),
            ("⬚  Select all", EditOp::SelectAll, has_text),
        ] {
            if ui.add_enabled(enabled, egui::Button::new(label).frame(false)).clicked() {
                actions.push(Action::ComposerEdit(op));
                ui.close();
            }
        }
    }

    /// Demo (`--view msgmenu`): the menu of a received message, with some text selected.
    pub(super) fn demo_message_menu(&mut self) {
        self.msg_menu = Some(MsgMenu { id: "demo-6".into(), pos: Pos2::new(720.0, 330.0), selection: "everything is green now".into(), opened: 0 });
    }

    /// A right-click on a message bubble opens its menu.
    pub(super) fn open_message_menu(&mut self, ctx: &egui::Context, id: String, pos: Pos2) {
        let has_sel = ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection();
        let selection = if has_sel { self.selected_text.lock().map(|g| g.clone()).unwrap_or_default() } else { String::new() };
        self.msg_menu = Some(MsgMenu { id, pos, selection, opened: self.frame });
    }

    pub(super) fn draw_message_menu(&mut self, ctx: &egui::Context, pal: &Palette, actions: &mut Vec<Action>) {
        let Some(menu) = &self.msg_menu else { return };
        let Some(m) = self.convs.values().flat_map(|v| v.iter()).find(|m| m.rec.id == menu.id) else {
            self.msg_menu = None;
            return;
        };
        let (id, text, outgoing, kind) = (m.rec.id.clone(), m.rec.text.clone(), m.rec.outgoing, m.rec.kind);
        let bot = super::homebot::is_bot(&m.rec.peer_id);
        let command = lancc::markdown::code_blocks(&text).into_iter().next();
        let mut chosen: Vec<Action> = Vec::new();
        let area = egui::Area::new(Id::unique("message-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.pos)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                        ui.set_width(210.0);
                        let mut item = |ui: &mut Ui, label: &str, color: Option<Color32>, action: Action| {
                            let t = match color {
                                Some(c) => RichText::new(label).color(c),
                                None => RichText::new(label),
                            };
                            if ui.add(egui::Button::new(t).frame(false).min_size(vec2(0.0, 26.0))).clicked() {
                                chosen.push(action);
                            }
                        };
                        if !menu.selection.trim().is_empty() {
                            item(ui, "📋  Copy selected text", None, Action::Copy(menu.selection.clone(), "Selected text"));
                        }
                        if !text.trim().is_empty() {
                            item(ui, "📋  Copy message", None, Action::Copy(text.clone(), "Message"));
                        }
                        if let Some(c) = &command {
                            item(ui, "📋  Copy command", None, Action::Copy(crate::ui::widgets::clean_command(c), "Command"));
                        }
                        if !bot && !outgoing {
                            item(ui, "↩  Reply", None, Action::Reply(id.clone()));
                        }
                        if !bot && outgoing && kind == lancc::protocol::MsgKind::Text {
                            item(ui, "✏  Edit", None, Action::EditMessage(id.clone()));
                        }
                        ui.separator();
                        item(ui, "🗑  Delete…", Some(pal.danger), Action::DeleteMessage(id.clone()));
                    });
                });
            });
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        let pressed_outside = self.frame > menu.opened + 1
            && ctx.input(|i| i.pointer.any_pressed())
            && pointer.is_some_and(|p| !area.response.rect.contains(p));
        if !chosen.is_empty() || pressed_outside || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.msg_menu = None;
        }
        actions.extend(chosen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_tools_work_on_the_selected_lines() {
        let t = "a\n  b\nc";
        // Indent lines 1-2 (selection from inside "a" to inside "b").
        let (s, ca, cb) = edit_lines(t, 0, 4, EditOp::Indent, "# ");
        assert_eq!(s, "    a\n      b\nc");
        assert_eq!((ca, cb), (0, "    a\n      b".chars().count()));
        // The changed lines stay selected, so the next tool applies to the same lines.
        let (s, _, _) = edit_lines(&s, ca, cb, EditOp::Outdent, "# ");
        assert_eq!(s, t);
        // Comment, then uncomment, keeping the indentation.
        let (s, _, _) = edit_lines(t, 2, 5, EditOp::Comment, "# ");
        assert_eq!(s, "a\n  # b\nc");
        let (s, _, _) = edit_lines(&s, 2, 7, EditOp::Comment, "# ");
        assert_eq!(s, t);
        // A cursor (no selection) works on its own line; tabs outdent too.
        let (s, _, _) = edit_lines("\tx", 1, 1, EditOp::Outdent, "# ");
        assert_eq!(s, "x");
        let (s, _, _) = edit_lines("SELECT 1", 0, 0, EditOp::Comment, "-- ");
        assert_eq!(s, "-- SELECT 1");
    }
}
