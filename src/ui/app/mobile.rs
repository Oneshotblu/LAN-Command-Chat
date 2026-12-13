//! Phone layout (one screen at a time), the picture picker used on Android,
//! clipboard access and the background-notification gate.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};

use super::*;
use crate::ui::theme::bold_family;
use crate::ui::widgets;
use egui::{Align, Align2, Color32, CornerRadius, FontId, Layout, RichText, Sense, vec2};
use lancc::netcheck::Severity;

/// Shared with network threads so a message that arrives while the app is in the
/// background can still raise a notification.
#[derive(Default)]
#[allow(dead_code)]
pub(crate) struct NotifyGate {
    focused: AtomicBool,
    allowed: AtomicBool,
    last_frame_ms: AtomicI64,
    counter: AtomicI64,
    /// "Stay connected with the screen off", in minutes (0 = off, -1 = always).
    keep_awake_min: AtomicI32,
}

#[allow(dead_code)]
impl NotifyGate {
    pub fn mark_frame(&self, focused: bool, allowed: bool) {
        self.focused.store(focused, Ordering::Relaxed);
        self.allowed.store(allowed, Ordering::Relaxed);
        self.last_frame_ms.store(lancc::now_ms(), Ordering::Relaxed);
    }
    /// True when nobody is looking at the app (unfocused, or no frame drawn lately).
    pub fn in_background(&self) -> bool {
        !self.focused.load(Ordering::Relaxed) || lancc::now_ms() - self.last_frame_ms.load(Ordering::Relaxed) > 3500
    }
    pub fn set_keep_awake(&self, minutes: i32) {
        self.keep_awake_min.store(minutes, Ordering::Relaxed);
    }
    pub fn allowed(&self) -> bool {
        self.allowed.load(Ordering::Relaxed)
    }
    pub fn next_id(&self) -> i32 {
        (self.counter.fetch_add(1, Ordering::Relaxed) % 1000) as i32 + 100
    }
}

/// State of the "stay connected with the screen off" locks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub(crate) enum Hold {
    Idle,
    Held,
    /// The time is up: stay released until the app is in front again.
    Expired,
}

/// What happens next to the locks. `minutes`: 0 = off, negative = always.
#[allow(dead_code)]
pub(crate) fn hold_step(hold: Hold, background: bool, minutes: i32, held_for: Duration) -> Hold {
    match (hold, background && minutes != 0) {
        (Hold::Idle, true) => Hold::Held,
        (Hold::Held, false) => Hold::Idle,
        (Hold::Held, true) if minutes > 0 && held_for >= Duration::from_secs(minutes as u64 * 60) => Hold::Expired,
        (Hold::Expired, false) => Hold::Idle,
        (h, _) => h,
    }
}

/// Phone: while the app is in the background (screen off), keep a wake lock and a Wi-Fi lock
/// for the time chosen in Settings, so messages and files keep arriving.
#[cfg(target_os = "android")]
pub(crate) fn spawn_keep_awake(gate: Arc<NotifyGate>) {
    std::thread::spawn(move || {
        let (mut hold, mut since) = (Hold::Idle, Instant::now());
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let minutes = gate.keep_awake_min.load(Ordering::Relaxed);
            let next = hold_step(hold, gate.in_background(), minutes, since.elapsed());
            if next == hold {
                continue;
            }
            if next == Hold::Held {
                // Android ends the wake lock by itself at the limit, even if this thread is frozen.
                let ms = if minutes > 0 { minutes as i64 * 60_000 } else { 0 };
                if !lancc::android::hold_awake(ms) {
                    continue; // refused: try again at the next tick
                }
                since = Instant::now();
            } else if hold == Hold::Held {
                lancc::android::release_awake();
            }
            hold = next;
        }
    });
}

/// Space (in points) to leave at the top and bottom of the phone screen.
pub(super) fn screen_insets(ctx: &egui::Context) -> (f32, f32) {
    #[cfg(target_os = "android")]
    {
        static BARS: std::sync::OnceLock<(i32, i32)> = std::sync::OnceLock::new();
        let ppp = ctx.pixels_per_point();
        let screen_h = ctx.content_rect().height() * ppp;
        let (bar_t, bar_b) = *BARS.get_or_init(lancc::android::system_bar_heights);
        let (mut t, mut b) = (bar_t as f32, bar_b as f32);
        if let Some([_, top, _, bottom]) = lancc::android::visible_rect()
            && (bottom as f32) <= screen_h + 1.0
        {
            t = t.max(top as f32);
            b = b.max(screen_h - bottom as f32); // the keyboard, when it's open
        }
        (t / ppp, b / ppp)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = ctx;
        (0.0, 0.0)
    }
}

/// Text on the system clipboard.
pub(super) fn clipboard_text() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        lancc::android::read_clipboard_text()
    }
    #[cfg(not(target_os = "android"))]
    {
        arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok().filter(|t| !t.is_empty())
    }
}

enum Source {
    File(PathBuf),
    Bytes(Arc<Vec<u8>>),
}

struct Item {
    name: String,
    source: Source,
}

/// Picture picker: the newest screenshots and photos on the device.
pub(crate) struct Gallery {
    screenshots_first: bool,
    items: Vec<Item>,
    thumbs: HashMap<usize, TextureHandle>,
    rx: Receiver<(usize, egui::ColorImage)>,
    started: bool,
    need_permission: bool,
    asked: bool,
    last_check: Instant,
}

fn image_ext(p: &std::path::Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"))
        .unwrap_or(false)
}

fn picture_dirs(screenshots_first: bool) -> Vec<PathBuf> {
    #[cfg(target_os = "android")]
    let root = PathBuf::from(lancc::android::external_storage());
    #[cfg(not(target_os = "android"))]
    let root = std::env::var("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    let shots = vec![root.join("Pictures").join("Screenshots"), root.join("DCIM").join("Screenshots")];
    let other = vec![root.join("DCIM").join("Camera"), root.join("Pictures"), root.join("Download"), root.join("Downloads")];
    if screenshots_first { shots.into_iter().chain(other).collect() } else { other.into_iter().chain(shots).collect() }
}

fn scan(screenshots_first: bool) -> Vec<Item> {
    let mut found: Vec<(std::time::SystemTime, PathBuf, bool)> = Vec::new();
    for (i, d) in picture_dirs(screenshots_first).into_iter().enumerate() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() || !image_ext(&p) || found.iter().any(|(_, q, _)| q == &p) {
                continue;
            }
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            found.push((t, p, i < 2));
        }
    }
    // Newest first; with "screenshots first", screenshots lead the list.
    found.sort_by(|a, b| {
        if screenshots_first { b.2.cmp(&a.2).then(b.0.cmp(&a.0)) } else { b.0.cmp(&a.0) }
    });
    found
        .into_iter()
        .take(48)
        .map(|(_, p, _)| Item { name: p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), source: Source::File(p) })
        .collect()
}

impl App {
    pub(super) fn open_gallery(&mut self, screenshots_first: bool) {
        let (_tx, rx) = unbounded();
        let mut g = Gallery {
            screenshots_first,
            items: Vec::new(),
            thumbs: HashMap::new(),
            rx,
            started: false,
            need_permission: false,
            asked: false,
            last_check: Instant::now(),
        };
        if self.opts.demo {
            for i in 0..6u32 {
                let img = lancc::imaging::sample_screenshot(1080, 2340 - i * 120, 11 + i);
                if let Ok(p) = lancc::imaging::prepare(&img) {
                    g.items.push(Item { name: format!("Screenshot_{}.png", 20261126 + i), source: Source::Bytes(Arc::new(p.bytes)) });
                }
            }
        } else {
            #[cfg(target_os = "android")]
            {
                let perm = lancc::android::photos_permission();
                let partial = lancc::android::sdk_int() >= 34
                    && lancc::android::has_permission("android.permission.READ_MEDIA_VISUAL_USER_SELECTED");
                g.need_permission = !lancc::android::has_permission(perm) && !partial;
            }
            if !g.need_permission {
                g.items = scan(screenshots_first);
            }
        }
        self.gallery = Some(g);
    }

    fn gallery_start_thumbs(&mut self, ctx: &egui::Context) {
        let Some(g) = &mut self.gallery else { return };
        if g.started || g.need_permission {
            return;
        }
        g.started = true;
        let (tx, rx) = unbounded();
        g.rx = rx;
        let jobs: Vec<(usize, Result<PathBuf, Arc<Vec<u8>>>)> = g
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| match &it.source {
                Source::File(p) => (i, Ok(p.clone())),
                Source::Bytes(b) => (i, Err(b.clone())),
            })
            .collect();
        let c = ctx.clone();
        std::thread::spawn(move || {
            for (i, src) in jobs {
                let bytes = match src {
                    Ok(p) => match std::fs::read(&p) {
                        Ok(b) => b,
                        Err(_) => continue,
                    },
                    Err(b) => (*b).clone(),
                };
                if let Ok(img) = lancc::imaging::decode(&bytes) {
                    let t = lancc::imaging::thumbnail(&img, 320);
                    let ci = egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw());
                    if tx.send((i, ci)).is_err() {
                        return;
                    }
                    c.request_repaint();
                }
            }
        });
    }

    /// The picture picker (full screen on phones).
    pub(super) fn draw_gallery(&mut self, ctx: &egui::Context, pal: &Palette) {
        // Waiting for the permission prompt to be answered.
        #[cfg(target_os = "android")]
        if let Some(g) = &mut self.gallery
            && g.need_permission
            && g.asked
            && g.last_check.elapsed() > Duration::from_millis(800)
        {
            g.last_check = Instant::now();
            let ok = lancc::android::has_permission(lancc::android::photos_permission())
                || (lancc::android::sdk_int() >= 34
                    && lancc::android::has_permission("android.permission.READ_MEDIA_VISUAL_USER_SELECTED"));
            if ok {
                g.need_permission = false;
                g.items = scan(g.screenshots_first);
            }
            ctx.request_repaint_after(Duration::from_millis(800));
        }
        self.gallery_start_thumbs(ctx);
        let mut pick: Option<usize> = None;
        let mut close = false;
        let mut ask = false;
        let mut settings = false;
        let screen = ctx.content_rect();
        let w = (screen.width() - 24.0).min(760.0);
        {
            let Some(g) = &mut self.gallery else { return };
            for (i, ci) in g.rx.try_iter().collect::<Vec<_>>() {
                g.thumbs.insert(i, ctx.load_texture(format!("gal-{i}"), ci, egui::TextureOptions::LINEAR));
            }
        }
        let g = self.gallery.as_ref().unwrap();
        let r = egui::Modal::new(Id::unique("gallery"))
            .frame(egui::Frame::new().fill(pal.panel).corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(14)))
            .show(ctx, |ui| {
                ui.set_width(w);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(if g.screenshots_first { "Pick a screenshot" } else { "Pick a picture" }).family(bold_family()).size(18.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new("✕").min_size(vec2(36.0, 36.0))).clicked() {
                            close = true;
                        }
                    });
                });
                if g.screenshots_first {
                    ui.label(
                        RichText::new("Take a screenshot with your phone's buttons (usually Power + Volume down), then tap it here.")
                            .size(13.0)
                            .color(pal.muted),
                    );
                }
                ui.add_space(6.0);
                if g.need_permission {
                    ui.add_space(20.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Allow access to your photos").family(bold_family()).size(16.0));
                        ui.label(RichText::new("LAN Command Chat needs to see your screenshots to send them. Pictures are only sent to the computers you choose, over your Wi-Fi.").color(pal.muted));
                        ui.add_space(10.0);
                        if widgets::primary_button(ui, pal, "  Allow access  ").clicked() {
                            ask = true;
                        }
                        if g.asked && ui.link("Not working? Open the app's settings").clicked() {
                            settings = true;
                        }
                    });
                    ui.add_space(20.0);
                    return;
                }
                if g.items.is_empty() {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new("No pictures found yet.").color(pal.muted)));
                    ui.add_space(30.0);
                    return;
                }
                let cols = ((w / 150.0).floor() as usize).clamp(3, 5);
                let cell = (w - (cols as f32 - 1.0) * 8.0) / cols as f32;
                egui::ScrollArea::vertical().max_height(screen.height() * 0.72).show(ui, |ui| {
                    for row in g.items.chunks(cols).enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            for (k, it) in row.1.iter().enumerate() {
                                let idx = row.0 * cols + k;
                                let (rect, resp) = ui.allocate_exact_size(vec2(cell, cell * 1.3), Sense::click());
                                ui.painter().rect_filled(rect, 8.0, pal.surface_hover);
                                match g.thumbs.get(&idx) {
                                    Some(t) => {
                                        let s = t.size_vec2();
                                        let k2 = (rect.width() / s.x).min(rect.height() / s.y);
                                        let ir = Rect::from_center_size(rect.center(), s * k2);
                                        ui.painter().image(t.id(), ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                    }
                                    None => {
                                        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "…", FontId::proportional(20.0), pal.muted);
                                    }
                                }
                                if resp.hovered() {
                                    ui.painter().rect_stroke(rect, 8.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
                                }
                                if resp.on_hover_text(&it.name).clicked() {
                                    pick = Some(idx);
                                }
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
            });
        if ask {
            #[cfg(target_os = "android")]
            {
                let mut perms = vec![lancc::android::photos_permission()];
                if lancc::android::sdk_int() >= 34 {
                    perms.push("android.permission.READ_MEDIA_VISUAL_USER_SELECTED");
                }
                lancc::android::request_permissions(&perms);
            }
            if let Some(g) = &mut self.gallery {
                g.asked = true;
                g.last_check = Instant::now();
            }
            ctx.request_repaint_after(Duration::from_millis(800));
        }
        if settings {
            #[cfg(target_os = "android")]
            lancc::android::open_app_settings();
        }
        if let Some(i) = pick {
            let g = self.gallery.take().unwrap();
            let it = &g.items[i];
            let bytes = match &it.source {
                Source::File(p) => std::fs::read(p).ok(),
                Source::Bytes(b) => Some((**b).clone()),
            };
            match bytes {
                Some(b) => self.attach_bytes(b, &it.name.clone()),
                None => self.toast("Couldn't open that picture.", ToastKind::Warn),
            }
        } else if close || r.should_close() {
            self.gallery = None;
        }
    }

    /// One screen at a time: the computer list, or a conversation, search or multi-send.
    pub(super) fn draw_mobile(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        // Keep clear of the status bar, navigation bar and on-screen keyboard.
        let (top, bottom) = screen_insets(ui.ctx());
        if top > 0.5 {
            egui::Panel::top("safe-top")
                .exact_size(top)
                .frame(egui::Frame::new().fill(pal.topbar))
                .show(ui, |_| {});
        }
        if bottom > 0.5 {
            egui::Panel::bottom("safe-bottom")
                .exact_size(bottom)
                .frame(egui::Frame::new().fill(pal.panel))
                .show(ui, |_| {});
        }
        let in_chat = self.active.is_some() && self.search.trim().is_empty() && !self.multi;
        if in_chat {
            let id = self.active.clone().unwrap();
            egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg)).show(ui, |ui| {
                self.draw_conversation(ui, pal, &id, actions);
            });
            return;
        }
        if self.multi {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg)).show(ui, |ui| {
                self.draw_mobile_multi(ui, pal, actions);
            });
            return;
        }
        egui::Panel::top("m-top")
            .frame(egui::Frame::new().fill(pal.topbar).inner_margin(Margin { left: 12, right: 8, top: 8, bottom: 8 }))
            .show(ui, |ui| self.draw_mobile_topbar(ui, pal, actions));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.panel)).show(ui, |ui| {
            if !self.search.trim().is_empty() {
                self.draw_search(ui, pal, actions);
            } else {
                self.draw_sidebar(ui, pal, actions);
            }
        });
    }

    fn draw_mobile_topbar(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(8), pal.accent);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, ">_", FontId::new(14.0, egui::FontFamily::Monospace), Color32::WHITE);
            // The four buttons on the right keep their room; the title gets what's left (on a
            // narrow phone it's shortened with "…" instead of running under the buttons).
            let gap = ui.spacing().item_spacing.x;
            let avail = ui.available_width();
            let title_w = ui
                .painter()
                .layout_no_wrap("LAN Command Chat".into(), FontId::new(17.0, bold_family()), Color32::WHITE)
                .size()
                .x;
            // Buttons a little narrower first (down to 32), then the title shortened.
            let button = ((avail - title_w - 4.0 * gap - 2.0) / 4.0).clamp(32.0, 40.0);
            let room = (avail - 4.0 * button - 4.0 * gap).max(0.0);
            ui.allocate_ui_with_layout(vec2(room, 30.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_max_width(room);
                ui.add(egui::Label::new(RichText::new("LAN Command Chat").family(bold_family()).size(17.0)).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let icon = move |ui: &mut Ui, t: &str, c: Color32| {
                    ui.add(egui::Button::new(RichText::new(t).size(18.0).color(c)).frame(false).min_size(vec2(button, 40.0)))
                };
                if icon(ui, "⚙", pal.text).on_hover_text("Settings").clicked() {
                    actions.push(Action::OpenSettings);
                }
                let worst = self.checks().iter().map(|c| c.severity).max().unwrap_or(Severity::Ok);
                let dot = match worst {
                    Severity::Problem => pal.danger,
                    Severity::Warning => pal.warn,
                    _ => pal.ok,
                };
                if icon(ui, "⬤", dot).on_hover_text("Network check").clicked() {
                    actions.push(Action::OpenNetCheck);
                }
                let dnd = self.settings.do_not_disturb;
                if icon(ui, if dnd { "🌙" } else { "🔔" }, if dnd { pal.warn } else { pal.muted })
                    .on_hover_text("Do Not Disturb")
                    .clicked()
                {
                    actions.push(Action::ToggleDnd);
                }
                if icon(ui, "🔍", pal.muted).on_hover_text("Search history").clicked() {
                    self.search_open = !self.search_open;
                    if self.search_open {
                        ui.ctx().memory_mut(|m| m.request_focus(search_id()));
                    } else {
                        self.search.clear();
                        self.search_results.clear();
                    }
                }
            });
        });
        if self.search_open {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .id(search_id())
                        .hint_text("Search history")
                        .desired_width(ui.available_width() - 48.0)
                        .margin(Margin::symmetric(10, 8)),
                );
                if r.changed() {
                    self.run_search();
                }
                if ui.add(egui::Button::new("✕").min_size(vec2(40.0, 36.0))).clicked() {
                    actions.push(Action::Back);
                }
            });
        }
    }

    fn draw_mobile_multi(&mut self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        let names: Vec<String> =
            self.multi_sel.iter().filter_map(|id| self.peer(id).map(|p| p.name().to_string())).collect();
        egui::Panel::top("m-multi-top")
            .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin { left: 6, right: 12, top: 8, bottom: 8 }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("←").size(20.0)).frame(false).min_size(vec2(40.0, 40.0))).clicked() {
                        actions.push(Action::Back);
                    }
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Send to several").family(bold_family()).size(16.5));
                        ui.label(RichText::new(format!("{} selected — tick the computers below", names.len())).size(12.5).color(pal.muted));
                    });
                });
            });
        egui::Panel::bottom("m-multi-composer")
            .frame(egui::Frame::new().fill(pal.panel).inner_margin(Margin { left: 10, right: 10, top: 10, bottom: 10 }))
            .show(ui, |ui| self.draw_composer(ui, pal, actions, &names));
        let ids: Vec<String> = {
            let mut v: Vec<&Peer> = self.peers.iter().collect();
            v.sort_by(|a, b| b.online().cmp(&a.online()).then(a.name().to_lowercase().cmp(&b.name().to_lowercase())));
            v.into_iter().map(|p| p.rec.device_id.clone()).collect()
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            for id in ids {
                let Some(p) = self.peer(&id) else { continue };
                let sel = self.multi_sel.contains(&id);
                if super::view::device_row(ui, pal, p, sel, true).clicked() {
                    actions.push(Action::ToggleMultiSel(id.clone()));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_follow_background_and_time() {
        let s = Duration::from_secs;
        assert_eq!(hold_step(Hold::Idle, true, 0, s(0)), Hold::Idle, "off");
        assert_eq!(hold_step(Hold::Idle, false, 30, s(0)), Hold::Idle, "in front");
        assert_eq!(hold_step(Hold::Idle, true, 30, s(0)), Hold::Held);
        assert_eq!(hold_step(Hold::Held, true, 30, s(29 * 60)), Hold::Held);
        assert_eq!(hold_step(Hold::Held, true, 30, s(30 * 60)), Hold::Expired);
        assert_eq!(hold_step(Hold::Held, true, -1, s(99 * 3600)), Hold::Held, "always");
        assert_eq!(hold_step(Hold::Held, false, 30, s(5)), Hold::Idle, "back in front");
        assert_eq!(hold_step(Hold::Expired, true, 30, s(0)), Hold::Expired, "no second round");
        assert_eq!(hold_step(Hold::Expired, false, 30, s(0)), Hold::Idle, "timer reset");
    }
}
