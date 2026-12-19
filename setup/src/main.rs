//! Setup for LAN Command Chat: a small installation wizard that carries the program inside it
//! (compressed). It installs for the current user only, without administrator rights:
//! the program goes to `%LOCALAPPDATA%\Programs\LAN Command Chat`, with Start menu (and, if
//! wanted, desktop) shortcuts and an entry in Windows Settings › Apps to uninstall it.
//!
//! `--quiet` installs with the default choices and no window (exit code 0 = done).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, RichText, Stroke, vec2};

const APP_NAME: &str = "LAN Command Chat";
const EXE_NAME: &str = "LAN Command Chat.exe";
const APK_NAME: &str = "LAN-Command-Chat.apk";
const VERSION: &str = env!("LANCC_VERSION");
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.deflate"));
static APK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/apk.deflate"));
static GUIDE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/USER-GUIDE.md"));
const ACCENT: Color32 = Color32::from_rgb(0x3d, 0x8b, 0xfd);

#[allow(dead_code)]
#[path = "../../src/gpu_check.rs"]
mod gpu_check;

#[allow(dead_code)]
mod icon {
    use std::path::Path;
    include!("../../build_icon.rs");
}

/// Where the program is installed (the same place the program's own `--install` uses).
fn install_dir() -> PathBuf {
    if let Ok(d) = std::env::var("LANCC_INSTALL_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    base.join("Programs").join(APP_NAME)
}

#[derive(Clone, Copy)]
struct Choices {
    desktop: bool,
    startup: bool,
}

enum Failure {
    /// The program is open, so its file can't be replaced.
    InUse,
    Other(String),
}

/// The desktop shortcut the program's installer creates.
fn desktop_link() -> Option<PathBuf> {
    std::env::var("USERPROFILE").ok().map(|u| PathBuf::from(u).join("Desktop").join(format!("{APP_NAME}.lnk")))
}

/// A running program's file can't be opened for writing.
fn is_running(exe: &Path) -> bool {
    exe.exists() && std::fs::OpenOptions::new().write(true).open(exe).is_err()
}

fn install(choices: Choices) -> Result<PathBuf, Failure> {
    if PAYLOAD.is_empty() {
        return Err(Failure::Other("This setup was built without the program inside. Build it again with build-release.ps1.".into()));
    }
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| Failure::Other(format!("Couldn't create the folder {}: {e}", dir.display())))?;
    let exe = dir.join(EXE_NAME);
    if is_running(&exe) {
        return Err(Failure::InUse);
    }
    // The old copy may still be closing after releasing its file: the new version would find the
    // "running copy" and exit, leaving none. Wait for it, then end it if it won't go.
    if !wait_no_copy(15) {
        taskkill(&["/F", "/T", "/IM", EXE_NAME]);
        wait_no_copy(5);
    }
    let data = miniz_oxide::inflate::decompress_to_vec(PAYLOAD)
        .map_err(|_| Failure::Other("The setup file is damaged. Download or copy it again.".into()))?;
    let tmp = dir.join(format!("{EXE_NAME}.new"));
    std::fs::write(&tmp, &data).map_err(|e| Failure::Other(format!("Couldn't write the program: {e}")))?;
    if let Err(e) = std::fs::rename(&tmp, &exe) {
        let _ = std::fs::remove_file(&tmp);
        return Err(if is_running(&exe) { Failure::InUse } else { Failure::Other(format!("Couldn't put the program in place: {e}")) });
    }
    let _ = std::fs::write(dir.join("USER-GUIDE.md"), GUIDE);
    // The Android app beside the program, when the setup carries it (removed with the folder on uninstall).
    if !APK.is_empty() {
        let apk = miniz_oxide::inflate::decompress_to_vec(APK)
            .map_err(|_| Failure::Other("The setup file is damaged. Download or copy it again.".into()))?;
        let tmp = dir.join(format!("{APK_NAME}.new"));
        std::fs::write(&tmp, &apk).map_err(|e| Failure::Other(format!("Couldn't write the Android app: {e}")))?;
        if let Err(e) = std::fs::rename(&tmp, dir.join(APK_NAME)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(Failure::Other(format!("Couldn't put the Android app in place: {e}")));
        }
    }
    // The program sets itself up: Start menu and desktop shortcuts, the Apps entry, startup.
    let mut cmd = Command::new(&exe);
    cmd.args(["--install", "--quiet"]);
    if !choices.desktop {
        cmd.arg("--no-desktop-shortcut");
    }
    if choices.startup {
        cmd.arg("--start-with-windows");
    }
    match cmd.status() {
        Ok(st) if st.success() => Ok(exe),
        Ok(st) => {
            let code = st.code().map(|c| c as u32).unwrap_or(0);
            gpu_check::log(&format!("the installed program's own set-up ended with code {code:#X}"));
            Err(Failure::Other(format!(
                "The program was copied, but it couldn't finish setting itself up (code {code:#X}). Run the setup again; if it happens again, the details are in %TEMP%\\LAN Command Chat Setup.log."
            )))
        }
        Err(e) => Err(Failure::Other(format!("The program was copied, but couldn't be started to finish ({e}).", ))),
    }
}

/// `taskkill` without a console window flashing up.
fn taskkill(args: &[&str]) {
    let mut cmd = Command::new("taskkill");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = cmd.status();
}

/// "Quit" for a running LAN Command Chat (1.0.19+), through its notification-area icon.
fn ask_tray_to_quit() {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn FindWindowW(class: *const u16, title: *const u16) -> *mut core::ffi::c_void;
            fn PostMessageW(hwnd: *mut core::ffi::c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        let class: Vec<u16> = "LANCommandChatTray".encode_utf16().chain(Some(0)).collect();
        let h = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if !h.is_null() {
            unsafe { PostMessageW(h, 0x0111, 2, 0) }; // WM_COMMAND, Quit
        }
    }
}

/// Wait up to `secs` for the program's file to be free.
fn wait_free(exe: &Path, secs: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        if !is_running(exe) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Is a copy still holding the program's "one copy only" mutex?
#[cfg(windows)]
fn copy_running() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> *mut core::ffi::c_void;
        fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let name: Vec<u16> = "Local\\LANCommandChat.Running".encode_utf16().chain(Some(0)).collect();
    let h = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
    if h.is_null() {
        false
    } else {
        unsafe { CloseHandle(h) };
        true
    }
}

#[cfg(not(windows))]
fn copy_running() -> bool {
    false
}

/// Wait up to `secs` for every copy to let go of the mutex (its file can already be free while it
/// is still closing).
fn wait_no_copy(secs: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        if !copy_running() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Close the open program before replacing it: first politely (like clicking its ✕), then, if it
/// doesn't go within a few seconds, by ending its process. True = its file is free.
fn close_running(exe: &Path) -> bool {
    if !is_running(exe) {
        return true;
    }
    // The program keeps running in the notification area when its window is closed: ask it to
    // quit like its icon's Quit does, then the usual polite close.
    ask_tray_to_quit();
    if wait_free(exe, 4) {
        return true;
    }
    taskkill(&["/IM", EXE_NAME]);
    if wait_free(exe, 5) {
        return true;
    }
    taskkill(&["/F", "/T", "/IM", EXE_NAME]);
    // Its helpers end with it (the administrator one when its pipe closes).
    wait_free(exe, 8)
}

/// Install with plain Windows message boxes, for PCs where the wizard's window can't be drawn.
fn install_without_window(choices: Choices, updating: bool) -> i32 {
    let what = if updating { "Update" } else { "Install" };
    if !message_box(&format!("{what} {APP_NAME} {VERSION} for this user?\n\nIt goes to your user folder: no administrator rights are needed."), true) {
        return 0;
    }
    let mut result = install(choices);
    if matches!(result, Err(Failure::InUse)) {
        close_running(&install_dir().join(EXE_NAME));
        result = install(choices);
    }
    match result {
        Ok(exe) => {
            let _ = Command::new(&exe).arg("--after-update").spawn();
            message_box(&format!("{APP_NAME} {VERSION} is installed. You'll find it in the Start menu."), false);
            0
        }
        Err(Failure::InUse) => {
            message_box(&format!("{APP_NAME} is still open, so it couldn't be replaced. Close it (also from the taskbar) and run the setup again."), false);
            2
        }
        Err(Failure::Other(e)) => {
            message_box(&e, false);
            1
        }
    }
}

/// A plain Windows message box (true = Yes / OK).
fn message_box(text: &str, yes_no: bool) -> bool {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBoxW(hwnd: *mut core::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide(&format!("{APP_NAME} Setup")));
        // MB_YESNO | MB_ICONQUESTION, or MB_OK | MB_ICONINFORMATION; MB_SETFOREGROUND
        let kind = if yes_no { 0x04 | 0x20 } else { 0x40 } | 0x0001_0000;
        let r = unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), kind) };
        r == 6 || r == 1 // IDYES, IDOK
    }
    #[cfg(not(windows))]
    {
        let _ = (text, yes_no);
        false
    }
}

#[derive(Clone)]
enum Step {
    Welcome,
    Working,
    Done(PathBuf),
    InUse,
    Failed(String),
}

struct Wizard {
    step: Step,
    choices: Choices,
    open_after: bool,
    rx: Option<Receiver<Result<PathBuf, Failure>>>,
    updating: bool,
    /// `--screenshot <file.png>`: save a picture of the window after a few frames and close.
    shot: Option<PathBuf>,
    frame: u32,
}

/// Minimal PNG writer (RGBA, one zlib stream) for `--screenshot`.
fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    let mut raw = Vec::with_capacity((w as usize * 4 + 1) * h as usize);
    for row in rgba.chunks_exact(w as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc(&body).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6));
    chunk(b"IEND", &[]);
    std::fs::write(path, out)
}

impl Wizard {
    fn start(&mut self, ctx: &egui::Context, close_first: bool) {
        let (tx, rx) = channel();
        let choices = self.choices;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if close_first {
                close_running(&install_dir().join(EXE_NAME));
            }
            let _ = tx.send(install(choices));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.step = Step::Working;
    }
}

fn button(ui: &mut egui::Ui, text: &str, primary: bool) -> egui::Response {
    let b = if primary {
        egui::Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(ACCENT)
    } else {
        egui::Button::new(text)
    };
    ui.add(b.corner_radius(CornerRadius::same(7)).min_size(vec2(110.0, 34.0)))
}

impl eframe::App for Wizard {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(rx) = &self.rx
            && let Ok(r) = rx.try_recv()
        {
            self.rx = None;
            self.step = match r {
                Ok(exe) => Step::Done(exe),
                Err(Failure::InUse) => Step::InUse,
                Err(Failure::Other(e)) => Step::Failed(e),
            };
        }
        if matches!(self.step, Step::Working) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let dark = ui.visuals().dark_mode;
        let muted = if dark { Color32::from_gray(170) } else { Color32::from_gray(90) };

        egui::Panel::top("head").exact_size(92.0).frame(egui::Frame::new().fill(ACCENT).inner_margin(Margin::symmetric(24, 0))).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(52.0, 52.0), egui::Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(12), Color32::WHITE);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, ">_", FontId::monospace(22.0), ACCENT);
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.add_space(18.0);
                    ui.label(RichText::new(APP_NAME).size(22.0).strong().color(Color32::WHITE));
                    ui.label(RichText::new(format!("Version {VERSION} · Setup")).size(13.0).color(Color32::from_white_alpha(220)));
                });
            });
        });

        let mut close = false;
        egui::Panel::bottom("foot").exact_size(64.0).frame(egui::Frame::new().inner_margin(Margin::symmetric(24, 0))).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &self.step {
                Step::Welcome => {
                    if button(ui, if self.updating { "Update" } else { "Install" }, true).clicked() {
                        self.start(&ctx, false);
                    }
                    if button(ui, "Cancel", false).clicked() {
                        close = true;
                    }
                }
                Step::Working => {
                    ui.add(egui::Spinner::new().size(22.0).color(ACCENT));
                }
                Step::Done(exe) => {
                    if button(ui, "Finish", true).clicked() {
                        if self.open_after {
                            let _ = Command::new(exe).arg("--after-update").spawn();
                        }
                        close = true;
                    }
                }
                Step::InUse => {
                    if button(ui, "Close it and continue", true).clicked() {
                        self.start(&ctx, true);
                    }
                    if button(ui, "Try again", false).clicked() {
                        self.start(&ctx, false);
                    }
                    if button(ui, "Cancel", false).clicked() {
                        close = true;
                    }
                }
                Step::Failed(_) => {
                    if button(ui, "Try again", true).clicked() {
                        self.start(&ctx, false);
                    }
                    if button(ui, "Close", false).clicked() {
                        close = true;
                    }
                }
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(Margin::symmetric(28, 22))).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            match &self.step {
                Step::Welcome => {
                    let title = if self.updating { "Update LAN Command Chat" } else { "Install LAN Command Chat" };
                    ui.label(RichText::new(title).size(19.0).strong());
                    ui.label("Chat, commands, files and remote control between the computers on your network. Nothing goes to the internet.");
                    if self.updating {
                        ui.label(RichText::new("An earlier version is installed: it will be replaced. Your messages and settings are kept.").color(muted));
                    }
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.choices.desktop, "Shortcut on the desktop");
                    ui.checkbox(&mut self.choices.startup, "Start with Windows (minimized)");
                    ui.checkbox(&mut self.open_after, "Open LAN Command Chat when setup is done");
                    ui.add_space(6.0);
                    ui.label(RichText::new("Installed for you only, no administrator rights needed. It will be in the Start menu and in Windows Settings › Apps, where you can uninstall it.").size(12.5).color(muted));
                    ui.label(RichText::new(format!("Folder: {}", install_dir().display())).size(12.0).color(muted));
                }
                Step::Working => {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Installing…").size(18.0).strong());
                        ui.label(RichText::new("Copying the program and creating the shortcuts.").color(muted));
                    });
                }
                Step::Done(_) => {
                    ui.label(RichText::new("LAN Command Chat is installed").size(19.0).strong().color(Color32::from_rgb(0x22, 0xa0, 0x5a)));
                    let where_ = if self.choices.desktop { "in the Start menu and on the desktop" } else { "in the Start menu" };
                    ui.label(format!("You'll find it {where_}."));
                    ui.label(RichText::new("The first time it opens, Windows may ask whether to allow it on your network: choose \"Allow\" so the other computers can reach this one.").color(muted));
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.open_after, "Open LAN Command Chat now");
                }
                Step::InUse => {
                    ui.label(RichText::new("LAN Command Chat is open").size(19.0).strong());
                    ui.label("It has to be closed so it can be updated. Close it yourself (including from the taskbar) and click Try again, or let the setup close it.");
                }
                Step::Failed(e) => {
                    ui.label(RichText::new("The installation didn't finish").size(19.0).strong().color(Color32::from_rgb(0xd9, 0x3b, 0x3b)));
                    ui.label(e.as_str());
                }
            }
            let _ = Stroke::NONE;
        });
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(path) = self.shot.clone() {
            self.frame += 1;
            ctx.request_repaint();
            if self.frame == 30 {
                let c = ctx.clone();
                ctx.request_screenshot(move |img| {
                    let rgba: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
                    let _ = write_png(&path, img.size[0] as u32, img.size[1] as u32, &rgba);
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                    c.request_repaint();
                });
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // An invisible copy checking one way of drawing the window.
    if let Some(code) = gpu_check::check_main(&args) {
        std::process::exit(code);
    }
    let choices = Choices { desktop: true, startup: false };
    if args.iter().any(|a| a == "--quiet" || a.eq_ignore_ascii_case("/S")) {
        let code = match install(choices) {
            Ok(_) => 0,
            Err(Failure::InUse) => 2,
            Err(Failure::Other(e)) => {
                eprintln!("{e}");
                1
            }
        };
        std::process::exit(code);
    }
    // `--update`: started by the app's red Update button. Wait for the app to close, install
    // without questions (keeping the desktop shortcut as it is), then open the new version.
    // If something goes wrong, the window opens on the matching page.
    let mut first_step = Step::Welcome;
    if args.iter().any(|a| a == "--update") {
        let exe = install_dir().join(EXE_NAME);
        // The app closes by itself after starting the update; if it's still there after a while,
        // close it (politely, then by force) so its file can be replaced.
        if !wait_free(&exe, 12) {
            close_running(&exe);
        }
        let keep = Choices { desktop: desktop_link().is_some_and(|l| l.exists()), startup: false };
        match install(keep) {
            Ok(installed) => {
                let _ = Command::new(&installed).arg("--after-update").spawn();
                std::process::exit(0);
            }
            Err(Failure::InUse) => first_step = Step::InUse,
            Err(Failure::Other(e)) => first_step = Step::Failed(e),
        }
    }
    let px = icon::draw(64);
    let rgba: Vec<u8> = px.iter().flatten().copied().collect();
    let viewport = egui::ViewportBuilder::default()
        .with_title(format!("{APP_NAME} Setup"))
        .with_inner_size([600.0, 430.0])
        .with_resizable(false)
        .with_maximize_button(false)
        .with_icon(egui::IconData { rgba, width: 64, height: 64 });
    let updating = install_dir().join(EXE_NAME).exists();
    // `--screenshot <file.png> [--page done|in-use]`: a picture of a page, for checking the design.
    let shot = args.iter().position(|a| a == "--screenshot").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
    let step = match page.as_str() {
        "done" => Step::Done(PathBuf::new()),
        "in-use" => Step::InUse,
        _ => first_step,
    };
    let viewport = if shot.is_some() { viewport.with_active(false) } else { viewport };
    let no_shot = shot.is_none();
    // How to draw the window here (checked safely in an invisible copy, see gpu_check); the log
    // goes to %TEMP%\LAN Command Chat Setup.log.
    let mode = if no_shot {
        let temp = std::env::temp_dir();
        gpu_check::start(&format!("{APP_NAME} Setup"), VERSION, Some(temp.join("LAN Command Chat Setup.log")), false);
        let exe = std::env::current_exe().unwrap_or_default();
        Some(gpu_check::choose(&exe, &temp.join("LAN Command Chat Setup drawing.txt"), VERSION))
    } else {
        None
    };
    // Drawn with Direct3D 12 / Vulkan, else OpenGL; if the PC can draw neither, install with
    // plain Windows message boxes instead of quitting without a word.
    let created = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let run = |mode: Option<gpu_check::Mode>| {
        let created = created.clone();
        let step = step.clone();
        let shot = shot.clone();
        eframe::run_native(
            &format!("{APP_NAME} Setup"),
            gpu_check::native_options(mode, viewport.clone()),
            Box::new(move |_cc| {
                created.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(Box::new(Wizard { step, choices, open_after: true, rx: None, updating, shot, frame: 0 }))
            }),
        )
    };
    let not_started = || !created.load(std::sync::atomic::Ordering::SeqCst);
    let mut result = run(mode);
    if let Err(e) = &result
        && not_started()
        && mode != Some(gpu_check::Mode::OpenGl)
    {
        gpu_check::log(&format!("the window couldn't be drawn ({e}): trying OpenGL"));
        result = run(Some(gpu_check::Mode::OpenGl));
    }
    if let Err(e) = &result
        && not_started()
        && no_shot
    {
        gpu_check::log(&format!("no window ({e}): installing with message boxes"));
        std::process::exit(install_without_window(choices, updating));
    }
    result
}
