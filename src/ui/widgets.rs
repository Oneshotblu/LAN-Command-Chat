//! Reusable drawing helpers: formatted messages, command blocks, small badges, times.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::LayoutJob;
use egui::{Align, Color32, CornerRadius, FontId, Id, Label, Layout, Margin, RichText, Sense, Stroke, TextFormat, Ui, WidgetText};
use lancc::markdown::{Block, Inline};

use super::theme::{Palette, bold_family};

/// Remembers which copy buttons were just clicked (to show "Copied").
pub type CopiedMap = HashMap<Id, Instant>;

/// Build a wrapped text layout for inline runs.
pub fn inline_job(runs: &[Inline], pal: &Palette, size: f32, color: Color32, base_bold: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    let normal = if base_bold { FontId::new(size, bold_family()) } else { FontId::proportional(size) };
    for r in runs {
        let (text, fmt) = match r {
            Inline::Text(t) => (t.as_str(), TextFormat { font_id: normal.clone(), color, ..Default::default() }),
            Inline::Bold(t) => (t.as_str(), TextFormat { font_id: FontId::new(size, bold_family()), color, ..Default::default() }),
            Inline::Italic(t) => (t.as_str(), TextFormat { font_id: normal.clone(), color, italics: true, ..Default::default() }),
            Inline::Code(t) => (
                t.as_str(),
                TextFormat {
                    font_id: FontId::monospace(size - 1.0),
                    color: if pal.dark { Color32::from_rgb(0xf5, 0xc0, 0x8a) } else { Color32::from_rgb(0xb4, 0x3c, 0x1c) },
                    background: pal.inline_code_bg,
                    ..Default::default()
                },
            ),
        };
        job.append(text, 0.0, fmt);
    }
    job
}

/// If every non-empty line starts with a shell prompt (`$ `, `PS> `, `> `), drop it so
/// the copied command can be pasted straight into a terminal.
pub fn clean_command(code: &str) -> String {
    let lines: Vec<&str> = code.lines().collect();
    let non_empty: Vec<&&str> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    for prefix in ["$ ", "PS> ", "> ", "# "] {
        if prefix == "# " {
            continue; // '#' is a comment in many shells; never strip it
        }
        if !non_empty.is_empty() && non_empty.iter().all(|l| l.trim_start().starts_with(prefix)) {
            return lines
                .iter()
                .map(|l| l.trim_start().strip_prefix(prefix).unwrap_or(l))
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    code.to_string()
}

/// What a button on a command block asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeAction {
    /// The command was copied to the clipboard.
    Copied(String),
    /// Run the command in PowerShell as administrator (after confirmation).
    RunAdmin(String),
}

/// Draw a command / code block with its prominent "Copy Command" button and, for
/// received commands on Windows, a "Run as admin" button.
pub fn code_block(
    ui: &mut Ui,
    pal: &Palette,
    lang: Option<&str>,
    code: &str,
    id: Id,
    copied: &mut CopiedMap,
    width: f32,
    run_button: bool,
) -> Option<CodeAction> {
    let mut result = None;
    egui::Frame::new()
        .fill(pal.code_bg)
        .stroke(Stroke::new(1.0, pal.code_border))
        .corner_radius(CornerRadius::same(8))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            // Header: language + Copy Command
            egui::Frame::new()
                .fill(pal.code_header)
                .corner_radius(CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 })
                .inner_margin(Margin { left: 12, right: 6, top: 5, bottom: 5 })
                .show(ui, |ui| {
                    ui.set_width(width - 18.0);
                    ui.horizontal(|ui| {
                        let label = lang.filter(|l| !l.is_empty()).unwrap_or("command");
                        ui.label(RichText::new(label).size(12.0).color(Color32::from_rgb(0x9a, 0xa7, 0xb8)).family(egui::FontFamily::Monospace));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let just = copied.get(&id).is_some_and(|t| t.elapsed() < Duration::from_millis(1600));
                            let (text, fill) = if just { ("✔ Copied", pal.ok) } else { ("📋 Copy Command", pal.accent) };
                            let btn = egui::Button::new(RichText::new(text).size(13.0).color(Color32::WHITE).family(bold_family()))
                                .fill(fill)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(6))
                                .min_size(egui::vec2(0.0, 26.0));
                            let r = ui.add(btn).on_hover_text("Copy this command to the clipboard");
                            if r.clicked() {
                                let clean = clean_command(code);
                                ui.ctx().copy_text(clean.clone());
                                copied.insert(id, Instant::now());
                                result = Some(CodeAction::Copied(clean));
                            }
                            if run_button {
                                let run = egui::Button::new(RichText::new("⚡ Run as admin").size(13.0).color(Color32::WHITE).family(bold_family()))
                                    .fill(Color32::from_rgb(0xc2, 0x41, 0x0c))
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(egui::vec2(0.0, 26.0));
                                if ui
                                    .add(run)
                                    .on_hover_text("Run this command in PowerShell as administrator. If that window is already open, the command waits its turn.")
                                    .clicked()
                                {
                                    result = Some(CodeAction::RunAdmin(clean_command(code)));
                                }
                            }
                            if just {
                                ui.ctx().request_repaint_after(Duration::from_millis(200));
                            }
                        });
                    });
                });
            // Code
            egui::Frame::new().inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 10 }).show(ui, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt(id.with("scroll"))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let job = cached_highlight_job(ui.ctx(), code, lang, true, 13.5);
                        ui.add(Label::new(WidgetText::LayoutJob(job)).extend().selectable(true));
                    });
            });
        });
    result
}

/// Colour for each kind of code token, like a code editor (Notepad++): on a dark or light background.
pub fn token_color(t: lancc::highlight::Tok, dark: bool) -> Color32 {
    use lancc::highlight::Tok;
    let c = |r, g, b| Color32::from_rgb(r, g, b);
    if dark {
        match t {
            Tok::Plain => c(0xd7, 0xe3, 0xf4),
            Tok::Keyword => c(0x56, 0x9c, 0xd6),
            Tok::Command => c(0xdc, 0xdc, 0xaa),
            Tok::String => c(0xce, 0x91, 0x78),
            Tok::Comment => c(0x6a, 0x99, 0x55),
            Tok::Number => c(0xb5, 0xce, 0xa8),
            Tok::Variable => c(0x9c, 0xdc, 0xfe),
            Tok::Parameter => c(0xc5, 0x86, 0xc0),
            Tok::Operator => c(0xf7, 0x8c, 0x6c),
            Tok::Punct => c(0xa9, 0xb4, 0xc4),
            Tok::Prompt => c(0x7d, 0xd3, 0xfc),
        }
    } else {
        match t {
            Tok::Plain => c(0x1f, 0x29, 0x37),
            Tok::Keyword => c(0x00, 0x00, 0xff),
            Tok::Command => c(0x80, 0x00, 0xff),
            Tok::String => c(0x80, 0x80, 0x80),
            Tok::Comment => c(0x00, 0x80, 0x00),
            Tok::Number => c(0xff, 0x80, 0x00),
            Tok::Variable => c(0xa0, 0x40, 0x10),
            Tok::Parameter => c(0x00, 0x80, 0xc0),
            Tok::Operator => c(0x00, 0x00, 0x80),
            Tok::Punct => c(0x44, 0x44, 0x44),
            Tok::Prompt => c(0x03, 0x69, 0xa1),
        }
    }
}

/// Code with syntax colours (language from the code fence, or guessed). The text is laid out
/// exactly as written: spaces, tabs and line breaks are kept.
pub fn highlight_job(code: &str, fence: Option<&str>, dark: bool, size: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let font = FontId::monospace(size);
    let lang = lancc::highlight::detect(code, fence);
    for (range, tok) in lancc::highlight::tokens(code, lang) {
        if let Some(text) = code.get(range) {
            job.append(text, 0.0, TextFormat { font_id: font.clone(), color: token_color(tok, dark), ..Default::default() });
        }
    }
    job
}

/// Most highlighted code blocks kept at once; the cache is emptied when it fills up.
const HIGHLIGHT_CACHE_MAX: usize = 256;

/// `highlight_job` for the code blocks of the chat, which are drawn every frame: the tokenizer
/// runs once per (code, language, theme, size) instead of once per frame.
fn cached_highlight_job(ctx: &egui::Context, code: &str, fence: Option<&str>, dark: bool, size: f32) -> Arc<LayoutJob> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (code, fence, dark, size.to_bits()).hash(&mut hasher);
    let key = hasher.finish();
    let id = Id::unique("code-highlight-cache");
    // The text is compared too, so a hash collision can never show the wrong code.
    let hit = ctx.data_mut(|d| d.get_temp_mut_or_default::<HashMap<u64, Arc<LayoutJob>>>(id).get(&key).filter(|j| j.text == code).cloned());
    if let Some(job) = hit {
        return job;
    }
    let job = Arc::new(highlight_job(code, fence, dark, size));
    ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<HashMap<u64, Arc<LayoutJob>>>(id);
        if cache.len() >= HIGHLIGHT_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, job.clone());
    });
    job
}

/// Draw a formatted message. Returns what a command block button asked for.
#[allow(clippy::too_many_arguments)]
pub fn markdown(
    ui: &mut Ui,
    pal: &Palette,
    blocks: &[Block],
    salt: Id,
    copied: &mut CopiedMap,
    width: f32,
    color: Color32,
    run_button: bool,
) -> Option<CodeAction> {
    let mut copied_text = None;
    for (i, b) in blocks.iter().enumerate() {
        match b {
            Block::Paragraph(runs) => {
                ui.add(Label::new(inline_job(runs, pal, 14.5, color, false)).wrap());
            }
            Block::Heading(level, runs) => {
                let size = match level {
                    1 => 19.0,
                    2 => 17.0,
                    _ => 15.5,
                };
                ui.add(Label::new(inline_job(runs, pal, size, color, true)).wrap());
            }
            Block::Bullet { indent, content } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(4.0 + *indent as f32 * 16.0);
                    ui.label(RichText::new("•").color(pal.accent).strong());
                    ui.add(Label::new(inline_job(content, pal, 14.5, color, false)).wrap());
                });
            }
            Block::Numbered { indent, number, content } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(4.0 + *indent as f32 * 16.0);
                    ui.label(RichText::new(format!("{number}.")).color(pal.accent).family(bold_family()));
                    ui.add(Label::new(inline_job(content, pal, 14.5, color, false)).wrap());
                });
            }
            Block::Quote(runs) => {
                ui.horizontal_top(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(3.0, 18.0), Sense::hover());
                    ui.painter().rect_filled(r, 1.0, pal.muted);
                    ui.add(Label::new(inline_job(runs, pal, 14.5, pal.muted, false)).wrap());
                });
            }
            Block::Code { lang, code } => {
                ui.add_space(2.0);
                if let Some(t) = code_block(ui, pal, lang.as_deref(), code, salt.with(i), copied, width, run_button) {
                    copied_text = Some(t);
                }
                ui.add_space(2.0);
            }
            Block::Gap => {
                ui.add_space(4.0);
            }
        }
    }
    copied_text
}

/// Does the message contain wide content (code blocks) that should use the full bubble width?
pub fn has_code(blocks: &[Block]) -> bool {
    blocks.iter().any(|b| matches!(b, Block::Code { .. }))
}

/// Small coloured dot.
pub fn dot(ui: &mut Ui, color: Color32, radius: f32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(radius * 2.0 + 2.0, radius * 2.0 + 2.0), Sense::hover());
    ui.painter().circle_filled(r.center(), radius, color);
}

/// A rounded pill label.
pub fn pill(ui: &mut Ui, text: impl Into<String>, fg: Color32, bg: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| ui.label(RichText::new(text.into()).size(12.0).color(fg)))
        .response
}

/// A filled accent button.
pub fn primary_button(ui: &mut Ui, pal: &Palette, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(pal.on_accent).family(bold_family()))
            .fill(pal.accent)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(7))
            .min_size(egui::vec2(0.0, 30.0)),
    )
}

/// A subtle (borderless) button.
#[allow(dead_code)]
pub fn ghost_button(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add(egui::Button::new(text).frame(false).min_size(egui::vec2(0.0, 28.0)))
}

/// Clock time of a timestamp ("14:32").
pub fn clock(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ts).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}

/// Day label for separators ("Today", "Yesterday", "Mon 3 Nov").
pub fn day_label(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(d) = Local.timestamp_millis_opt(ts).single() else { return String::new() };
    let today = Local::now().date_naive();
    let day = d.date_naive();
    if day == today {
        "Today".into()
    } else if Some(day) == today.pred_opt() {
        "Yesterday".into()
    } else {
        d.format("%a %e %b %Y").to_string()
    }
}

/// Calendar day key (for grouping).
pub fn day_key(ts: i64) -> i64 {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ts).single().map(|d| d.date_naive().num_days_from_ce() as i64).unwrap_or(0)
}

use chrono::Datelike as _;

/// "just now", "5 min ago", "3 h ago", "yesterday", "12 Oct".
pub fn relative(ts: i64) -> String {
    if ts <= 0 {
        return "never".into();
    }
    let secs = ((lancc::now_ms() - ts) / 1000).max(0);
    match secs {
        0..=44 => "just now".into(),
        45..=3599 => format!("{} min ago", (secs / 60).max(1)),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => {
            let d = day_label(ts);
            if d == "Yesterday" { "yesterday".into() } else { d }
        }
    }
}

/// Human file size.
pub fn size_label(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}
