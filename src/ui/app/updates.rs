//! Updates from GitHub (https://github.com/Oneshotblu/LAN-Command-Chat): a check in the
//! background, the red "Update" button in the top bar, and installing the new version
//! (download → size and SHA-256 check → the setup installs it and opens the new version).

use super::*;
use crate::ui::theme::bold_family;
use egui::{Align, Color32, CornerRadius, Layout, RichText, vec2};
use lancc::update::{self, Release};

/// First automatic check a little after start, then every few hours.
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(8);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

#[derive(Default)]
pub(super) struct UpdateState {
    /// A newer version found on GitHub.
    pub(super) available: Option<Release>,
    /// Last result, for Settings ("You have the latest version", errors…).
    pub(super) status: Option<String>,
    checking: Option<Receiver<Result<Release, String>>>,
    last_check: Option<Instant>,
    /// The "Update to …?" dialog is open.
    pub(super) confirm: bool,
    downloading: Option<Receiver<Result<(PathBuf, bool), String>>>,
    error: Option<String>,
    announced: bool,
}

impl App {
    /// Updates are installed with the Windows setup.
    pub(super) fn updates_supported(&self) -> bool {
        cfg!(windows) && !self.mobile
    }

    pub(super) fn check_updates_now(&mut self) {
        if self.opts.demo || !self.updates_supported() || self.update.checking.is_some() {
            return;
        }
        let (tx, rx) = unbounded();
        let c = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(update::fetch_latest());
            c.request_repaint();
        });
        self.update.checking = Some(rx);
        self.update.last_check = Some(Instant::now());
        self.update.status = Some("Checking GitHub…".into());
    }

    pub(super) fn pump_updates(&mut self, ctx: &egui::Context) {
        if self.settings.check_updates && !self.opts.demo && self.updates_supported() {
            let due = match self.update.last_check {
                None => self.started.elapsed() > FIRST_CHECK_AFTER,
                Some(t) => t.elapsed() > CHECK_EVERY,
            };
            if due {
                self.check_updates_now();
            }
        }
        if let Some(rx) = &self.update.checking
            && let Ok(result) = rx.try_recv()
        {
            self.update.checking = None;
            match result {
                Ok(rel) if update::is_newer(rel.version, lancc::VERSION) => {
                    let v = update::version_string(rel.version);
                    self.update.status = Some(format!("Version {v} is available (you have {}).", lancc::VERSION));
                    if !self.update.announced {
                        self.update.announced = true;
                        self.toast(format!("LAN Command Chat {v} is available: click the red Update button at the top."), ToastKind::Info);
                    }
                    self.update.available = Some(rel);
                }
                Ok(_) => {
                    self.update.status = Some(format!("You have the latest version ({}).", lancc::VERSION));
                    self.update.available = None;
                }
                Err(e) => self.update.status = Some(e),
            }
        }
        if let Some(rx) = &self.update.downloading
            && let Ok(result) = rx.try_recv()
        {
            self.update.downloading = None;
            match result {
                // The setup (or, when the release has only the program, the program itself) waits
                // for this window to close, installs the new version and opens it.
                Ok((file, self_update)) => {
                    let arg = if self_update { "--update-self" } else { "--update" };
                    match std::process::Command::new(&file).arg(arg).spawn() {
                        Ok(_) => self.quit_for_update(ctx),
                        Err(e) => self.update.error = Some(format!("The update couldn't be started: {e}")),
                    }
                }
                Err(e) => self.update.error = Some(e),
            }
        }
    }

    /// The setup is waiting to replace this program: end what's running and close for sure.
    fn quit_for_update(&mut self, ctx: &egui::Context) {
        self.quit_app(ctx);
        // If closing the window gets stuck, leave anyway: the setup can't update a running program.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(6));
            std::process::exit(0);
        });
    }

    fn start_update(&mut self) {
        let Some(rel) = self.update.available.clone() else { return };
        // The setup installs itself; a release with only the program .exe updates in place.
        let (asset, self_update) = match rel.setup.clone() {
            Some(a) => (a, false),
            None => match rel.program.clone() {
                Some(a) => (a, true),
                None => {
                    // Neither asset in that release: show the release page instead.
                    platform::shell_open(&rel.page);
                    self.update.confirm = false;
                    return;
                }
            },
        };
        let dir = std::env::temp_dir().join("LAN Command Chat update");
        let dest = dir.join(lancc::protocol::sanitize_file_name(&asset.name));
        let (tx, rx) = unbounded();
        let c = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let r = std::fs::create_dir_all(&dir)
                .map_err(|e| format!("Couldn't prepare the download folder: {e}"))
                .and_then(|_| update::download(&asset, &dest))
                .map(|_| (dest, self_update));
            let _ = tx.send(r);
            c.request_repaint();
        });
        self.update.downloading = Some(rx);
        self.update.error = None;
    }

    /// The red button in the top bar while a newer version is available.
    pub(super) fn draw_update_button(&mut self, ui: &mut Ui) {
        let Some(rel) = &self.update.available else { return };
        let label = format!("⬆  Update to {}", update::version_string(rel.version));
        let b = egui::Button::new(RichText::new(label).size(13.5).family(bold_family()).color(Color32::WHITE))
            .fill(Color32::from_rgb(0xdc, 0x26, 0x26))
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(17))
            .min_size(vec2(0.0, super::view::TOP_H));
        if ui.add(b).on_hover_text("A new version of LAN Command Chat is available on GitHub").clicked() {
            self.update.confirm = true;
        }
    }

    /// "Update to …?" with what happens, the download progress and the release notes link.
    pub(super) fn draw_update_dialog(&mut self, ctx: &egui::Context, pal: &Palette, frame: egui::Frame) {
        if !self.update.confirm {
            return;
        }
        let Some(rel) = self.update.available.clone() else {
            self.update.confirm = false;
            return;
        };
        let v = update::version_string(rel.version);
        let size_mb = rel.setup.as_ref().or(rel.program.as_ref()).map(|a| a.size as f64 / 1_048_576.0).unwrap_or(0.0);
        let busy = self.update.downloading.is_some();
        let (mut go, mut notes, mut later) = (false, false, false);
        let r = egui::Modal::new(Id::unique("update-dialog")).frame(frame).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 56.0).clamp(260.0, 520.0));
            ui.label(RichText::new(format!("⬆  Update LAN Command Chat to {v}?")).family(bold_family()).size(19.0));
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(format!(
                    "You have version {}. The new version is downloaded from GitHub ({size_mb:.0} MB) and checked, then installed. \
                     LAN Command Chat closes and opens again by itself; your messages and settings are kept.",
                    lancc::VERSION
                ))
                .wrap(),
            );
            if !rel.notes.trim().is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("What's new").family(bold_family()).size(13.5));
                egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(rel.notes.trim()).size(12.5).color(pal.muted)).wrap());
                });
            }
            if busy {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(pal.accent));
                    ui.label("Downloading and checking the new version…");
                });
            }
            if let Some(e) = &self.update.error {
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(format!("⚠ {e}")).color(pal.danger)).wrap());
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b = egui::Button::new(RichText::new("Update now").color(Color32::WHITE).family(bold_family()))
                    .fill(Color32::from_rgb(0xdc, 0x26, 0x26))
                    .corner_radius(CornerRadius::same(7))
                    .min_size(vec2(0.0, 32.0));
                if ui.add_enabled(!busy, b).clicked() {
                    go = true;
                }
                if ui.add(egui::Button::new("What's new").min_size(vec2(0.0, 32.0))).on_hover_text("Open the release page on GitHub").clicked() {
                    notes = true;
                }
                if ui.add_enabled(!busy, egui::Button::new("Later").min_size(vec2(0.0, 32.0))).clicked() {
                    later = true;
                }
            });
        });
        if go {
            self.start_update();
        }
        if notes {
            platform::shell_open(&rel.page);
        }
        if later || (r.should_close() && !busy) {
            self.update.confirm = false;
            self.update.error = None;
        }
    }

    /// Demo (`--view update` / `update-dialog`): pretend GitHub has a newer version.
    pub(super) fn demo_update(&mut self, dialog: bool) {
        let mut parts = lancc::VERSION.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        let v = (parts.next().unwrap_or(1), parts.next().unwrap_or(0), parts.next().unwrap_or(0) + 1);
        let name = format!("LAN-Command-Chat-Setup-{}.exe", update::version_string(v));
        self.update.available = Some(Release {
            version: v,
            page: update::RELEASES_PAGE.into(),
            notes: "Faster remote desktop, side command box, update button.".into(),
            setup: Some(update::Asset { url: format!("{}/download/{name}", update::RELEASES_PAGE), name, size: 24_008_192, sha256: None }),
            program: None,
            apk: None,
        });
        self.update.confirm = dialog;
    }
}
