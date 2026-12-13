//! Sending and receiving any kind of file (APK, EXE, ZIP, PDF…): attaching, the file
//! card in the conversation, opening / showing / saving, and the phone file browser.

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Sense, vec2};
use lancc::protocol::MAX_FILE;

/// Picture formats that are sent as screenshots (everything else is sent as a file).
pub(super) fn is_image_path(p: &std::path::Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp"))
}

/// Files that run code when opened — opening one asks first.
fn is_program(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "vbs" | "js" | "jse" | "wsf" | "scr" | "com" | "lnk" | "reg" | "hta" | "cpl" | "jar" | "apk" | "msix" | "appx"
    )
}

/// A small icon for a file type.
pub(super) fn file_icon(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "apk" | "aab" => "📱",
        "exe" | "msi" | "msix" | "appx" | "com" => "⚙",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" => "📦",
        "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "odt" => "📄",
        "xls" | "xlsx" | "csv" => "📊",
        "ps1" | "bat" | "cmd" | "sh" | "py" | "json" | "xml" | "yaml" | "yml" | "ini" | "log" | "conf" => "📝",
        "mp4" | "mkv" | "avi" | "mov" => "🎞",
        "mp3" | "wav" | "flac" | "ogg" => "🎵",
        _ => "📄",
    }
}

/// One entry of the phone file browser.
pub(crate) struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    size: u64,
}

/// Simple file browser (Android has no file picker an app can use without Java code).
pub(crate) struct FileBrowser {
    root: PathBuf,
    dir: PathBuf,
    entries: Vec<Entry>,
    need_permission: bool,
    asked: bool,
    last_check: Instant,
}

fn storage_root() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        PathBuf::from(lancc::android::external_storage())
    }
    #[cfg(not(target_os = "android"))]
    {
        std::env::var("USERPROFILE").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."))
    }
}

fn list_dir(dir: &std::path::Path) -> Vec<Entry> {
    let mut v: Vec<Entry> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .map(|e| {
                    let md = e.metadata().ok();
                    Entry {
                        name: e.file_name().to_string_lossy().to_string(),
                        path: e.path(),
                        is_dir: md.as_ref().is_some_and(|m| m.is_dir()),
                        size: md.map(|m| m.len()).unwrap_or(0),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v
}

impl App {
    /// Attach a file to send as is.
    pub(super) fn attach_file(&mut self, path: PathBuf) {
        let size = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => {
                self.toast("That's a folder. Zip it first, then send the zip file.", ToastKind::Info);
                return;
            }
            Err(e) => {
                self.toast(format!("Couldn't open the file: {e}"), ToastKind::Warn);
                return;
            }
        };
        if size > MAX_FILE {
            self.toast("That file is larger than 4 GB and can't be sent.", ToastKind::Warn);
            return;
        }
        let name = lancc::protocol::sanitize_file_name(&path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        self.composer.attachment = Some(Attachment {
            label: name.clone(),
            rx: None,
            prepared: None,
            thumb: None,
            error: None,
            file: Some((path, name, size)),
        });
        self.focus_composer = true;
    }

    /// Attach whatever was dropped or chosen: pictures as screenshots, anything else as a file.
    pub(super) fn attach_path(&mut self, path: PathBuf) {
        if is_image_path(&path)
            && let Ok(b) = std::fs::read(&path)
            && lancc::imaging::decode(&b).is_ok()
        {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            self.attach_bytes(b, &name);
            return;
        }
        self.attach_file(path);
    }

    /// Stored path of a file message (if it's still there).
    fn file_of(&self, msg_id: &str) -> Option<(PathBuf, String)> {
        let rec = self
            .convs
            .values()
            .flat_map(|c| c.iter())
            .find(|m| m.rec.id == msg_id)
            .map(|m| m.rec.clone())
            .or_else(|| self.store.message(msg_id))?;
        let name = rec.file_name?;
        let p = self.store.file_path(msg_id, &name);
        p.exists().then_some((p, name))
    }

    pub(super) fn file_action(&mut self, a: Action) {
        let id = match &a {
            Action::OpenFile(id) | Action::RevealFile(id) | Action::SaveFileAs(id) => id.clone(),
            _ => return,
        };
        let Some((path, name)) = self.file_of(&id) else {
            self.toast("This file is no longer in the history folder.", ToastKind::Warn);
            return;
        };
        match a {
            Action::OpenFile(_) => {
                if is_program(&name) {
                    self.confirm_open = Some(path);
                } else {
                    platform::shell_open(&path.to_string_lossy());
                }
            }
            Action::RevealFile(_) => platform::reveal_in_explorer(&path),
            Action::SaveFileAs(_) => self.save_file_copy(&path, &name),
            _ => {}
        }
    }

    #[cfg(not(target_os = "android"))]
    fn save_file_copy(&mut self, path: &std::path::Path, name: &str) {
        if let Some(dest) = rfd::FileDialog::new().set_file_name(name).save_file() {
            match std::fs::copy(path, &dest) {
                Ok(_) => self.toast(format!("Saved to {}", dest.display()), ToastKind::Ok),
                Err(e) => self.toast(format!("Couldn't save: {e}"), ToastKind::Warn),
            }
        }
    }

    /// Phones: copy into Download › LAN Command Chat, where the Files app can open it
    /// (tapping an APK there installs it).
    #[cfg(target_os = "android")]
    fn save_file_copy(&mut self, path: &std::path::Path, name: &str) {
        let dir = std::path::Path::new(&lancc::android::external_storage()).join("Download").join(lancc::APP_NAME);
        let dest = dir.join(name);
        match std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(path, &dest)) {
            Ok(_) => {
                lancc::android::media_scan(&dest.to_string_lossy());
                self.toast(format!("Saved to Download › {} › {name}. Open it from the Files app.", lancc::APP_NAME), ToastKind::Ok);
            }
            Err(_) => {
                self.toast("Couldn't save to Downloads. Allow \"All files access\" for LAN Command Chat, then try again.", ToastKind::Warn);
                lancc::android::request_all_files_access();
            }
        }
    }

    /// The file card inside a message bubble.
    pub(super) fn draw_file_card(&self, ui: &mut Ui, pal: &Palette, m: &UiMsg, width: f32, actions: &mut Vec<Action>) {
        let name = m.rec.file_name.clone().unwrap_or_else(|| "file".into());
        egui::Frame::new()
            .fill(if pal.dark { Color32::from_black_alpha(60) } else { Color32::from_black_alpha(10) })
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(width - 20.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(file_icon(&name)).size(26.0));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(egui::Label::new(RichText::new(&name).family(bold_family()).size(14.0)).truncate());
                        ui.label(RichText::new(widgets::size_label(m.rec.image_bytes)).size(12.0).color(pal.muted));
                    });
                });
                if let Some((s, t)) = self.send_progress.get(&m.rec.id) {
                    let f = if *t > 0 { *s as f32 / *t as f32 } else { 0.0 };
                    ui.add(
                        egui::ProgressBar::new(f)
                            .desired_height(10.0)
                            .fill(pal.accent)
                            .text(RichText::new(format!("Sending {}% of {}", (f * 100.0) as u32, widgets::size_label(*t))).size(11.0)),
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let btn = |ui: &mut Ui, t: &str| ui.add(egui::Button::new(RichText::new(t).size(12.5)).min_size(vec2(0.0, 28.0)));
                    if cfg!(target_os = "android") {
                        if btn(ui, "⬇ Save to Downloads").clicked() {
                            actions.push(Action::SaveFileAs(m.rec.id.clone()));
                        }
                    } else {
                        if btn(ui, "Open").on_hover_text("Open the file").clicked() {
                            actions.push(Action::OpenFile(m.rec.id.clone()));
                        }
                        if btn(ui, "Show in folder").on_hover_text("Show the file in Explorer").clicked() {
                            actions.push(Action::RevealFile(m.rec.id.clone()));
                        }
                        if btn(ui, "Save as…").on_hover_text("Save a copy somewhere else").clicked() {
                            actions.push(Action::SaveFileAs(m.rec.id.clone()));
                        }
                    }
                });
            });
    }

    /// "Open this program?" — shown before opening EXE, MSI, scripts, APK…
    pub(super) fn draw_confirm_open(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        let Some(path) = self.confirm_open.clone() else { return };
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let width = (ctx.content_rect().width() - 56.0).clamp(200.0, 440.0);
        let (mut close, mut open) = (false, false);
        let r = egui::Modal::new(Id::unique("confirm-open")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            ui.label(RichText::new(format!("Run {name}?")).family(bold_family()).size(18.0));
            ui.add(
                egui::Label::new(
                    RichText::new("This file is a program or script. Only run it if you trust the person who sent it and you expected it.")
                        .color(pal.muted),
                )
                .wrap(),
            );
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary_button(ui, pal, "  Run it  ").clicked() {
                    open = true;
                }
                if ui.add(egui::Button::new("Show in folder").min_size(vec2(0.0, 30.0))).clicked() {
                    platform::reveal_in_explorer(&path);
                    close = true;
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 30.0))).clicked() {
                    close = true;
                }
            });
        });
        if open {
            platform::shell_open(&path.to_string_lossy());
            self.confirm_open = None;
        } else if close || r.should_close() {
            self.confirm_open = None;
        }
    }

    pub(super) fn open_file_browser(&mut self) {
        let root = storage_root();
        let start = ["Download", "Downloads"].iter().map(|d| root.join(d)).find(|p| p.is_dir()).unwrap_or_else(|| root.clone());
        #[cfg(target_os = "android")]
        let need_permission = !lancc::android::has_all_files_access();
        #[cfg(not(target_os = "android"))]
        let need_permission = false;
        let entries = if self.opts.demo {
            // Demo mode never looks at the person's own files.
            [("Tools", true, 0u64), ("LAN-Command-Chat-1.0.5.apk", false, 10_519_435), ("deploy-hotfix-2.4.1.zip", false, 4_718_592), ("setup-agent.exe", false, 2_412_544), ("server-notes.pdf", false, 318_976)]
                .into_iter()
                .map(|(n, d, s)| Entry { name: n.into(), path: start.join(n), is_dir: d, size: s })
                .collect()
        } else if need_permission {
            Vec::new()
        } else {
            list_dir(&start)
        };
        self.file_browser =
            Some(FileBrowser { root, dir: start, entries, need_permission, asked: false, last_check: Instant::now() });
    }

    /// The phone file browser.
    pub(super) fn draw_file_browser(&mut self, ctx: &egui::Context, pal: &Palette) {
        #[cfg(target_os = "android")]
        if let Some(b) = &mut self.file_browser
            && b.need_permission
            && b.asked
            && b.last_check.elapsed() > Duration::from_millis(800)
        {
            b.last_check = Instant::now();
            if lancc::android::has_all_files_access() {
                b.need_permission = false;
                b.entries = list_dir(&b.dir);
            }
            ctx.request_repaint_after(Duration::from_millis(800));
        }
        let Some(b) = &self.file_browser else { return };
        let screen = ctx.content_rect();
        let w = (screen.width() - 24.0).min(760.0);
        let (mut close, mut ask) = (false, false);
        let mut go: Option<PathBuf> = None;
        let mut pick: Option<PathBuf> = None;
        let r = egui::Modal::new(Id::unique("file-browser"))
            .frame(egui::Frame::new().fill(pal.panel).corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(14)))
            .show(ctx, |ui| {
                ui.set_width(w);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Send a file").family(bold_family()).size(18.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new("✕").min_size(vec2(36.0, 36.0))).clicked() {
                            close = true;
                        }
                    });
                });
                if b.need_permission {
                    ui.add_space(16.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Allow access to your files").family(bold_family()).size(16.0));
                        ui.add(
                            egui::Label::new(
                                RichText::new("To send APKs, EXEs and other files, Android needs \"All files access\" for LAN Command Chat. Turn it on in the screen that opens, then come back.")
                                    .color(pal.muted),
                            )
                            .wrap(),
                        );
                        ui.add_space(10.0);
                        if widgets::primary_button(ui, pal, "  Allow access  ").clicked() {
                            ask = true;
                        }
                    });
                    ui.add_space(16.0);
                    return;
                }
                let rel = b.dir.strip_prefix(&b.root).map(|p| p.display().to_string()).unwrap_or_else(|_| b.dir.display().to_string());
                ui.horizontal(|ui| {
                    if b.dir != b.root && ui.add(egui::Button::new("⬆ Up").min_size(vec2(0.0, 34.0))).clicked() {
                        go = b.dir.parent().map(|p| p.to_path_buf());
                    }
                    ui.add(egui::Label::new(RichText::new(format!("📁 {}", if rel.is_empty() { "Phone storage".into() } else { rel })).color(pal.muted)).truncate());
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(screen.height() * 0.65).show(ui, |ui| {
                    if b.entries.is_empty() {
                        ui.label(RichText::new("This folder is empty.").color(pal.muted));
                    }
                    for e in &b.entries {
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(rect, 6.0, pal.surface_hover);
                        }
                        let icon = if e.is_dir { "📁" } else { file_icon(&e.name) };
                        ui.painter().text(rect.left_center() + vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(18.0), pal.text);
                        let label = super::view::truncate(&e.name, 40);
                        ui.painter().text(rect.left_center() + vec2(38.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.5), pal.text);
                        if !e.is_dir {
                            ui.painter().text(rect.right_center() - vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, widgets::size_label(e.size), egui::FontId::proportional(12.0), pal.muted);
                        }
                        if resp.clicked() {
                            if e.is_dir { go = Some(e.path.clone()) } else { pick = Some(e.path.clone()) }
                        }
                    }
                });
            });
        if ask {
            #[cfg(target_os = "android")]
            lancc::android::request_all_files_access();
            if let Some(b) = &mut self.file_browser {
                b.asked = true;
                b.last_check = Instant::now();
            }
            ctx.request_repaint_after(Duration::from_millis(800));
        }
        if let Some(dir) = go
            && let Some(b) = &mut self.file_browser
        {
            b.entries = list_dir(&dir);
            b.dir = dir;
        }
        if let Some(p) = pick {
            self.file_browser = None;
            self.attach_path(p);
        } else if close || r.should_close() {
            self.file_browser = None;
        }
    }
}

/// Short text describing a file message (notifications, replies, search).
pub(super) fn file_snippet(rec: &MessageRecord) -> String {
    let name = rec.file_name.clone().unwrap_or_else(|| "file".into());
    let caption = markdown::snippet(&rec.text, 60);
    if caption.is_empty() { format!("{} {name}", file_icon(&name)) } else { format!("{} {name} — {caption}", file_icon(&name)) }
}
