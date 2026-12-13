//! LAN Command Chat — fast, encrypted chat for commands, code and screenshots
//! between PCs on the same local network.
//!
//! Options:
//!   --screenshot <file.png>  start with sample data, draw ~120 frames, save the window and exit
//!   --demo                   start with sample data (no network, nothing saved)
//!   --minimized              start minimized (used by "Start with Windows")
//!   --install [--quiet]      install for the current user (Start menu, desktop, Apps list)
//!   --uninstall [--quiet]    remove the installation (history is kept)
//!   --update-self            replace the installed copy (release with only the program .exe)

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gpu_check;
mod ui;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ui::app::{App, Options};

/// Started by the setup right after an update: the old copy may still be closing.
fn after_update(args: &[String]) -> bool {
    args.iter().any(|a| a == "--after-update")
}

/// Started by the program itself after the graphics card failed (see gpu_check): the old copy is closing.
fn gpu_restart(args: &[String]) -> bool {
    args.iter().any(|a| a == "--gpu-restart")
}

/// `LANCC_SIMULATE_GPU_PANIC=1` (tests): after ~60 frames, panic like egui-wgpu does when the graphics card is lost.
struct SimulateGpuPanic(u32);

impl egui::plugin::Plugin for SimulateGpuPanic {
    fn debug_name(&self) -> &'static str {
        "simulate-gpu-panic"
    }

    fn output_hook(&mut self, ctx: &egui::Context, _output: &mut egui::FullOutput) {
        self.0 += 1;
        if self.0 >= 60 {
            panic!("Failed to create staging buffer for index data (simulated)");
        }
        ctx.request_repaint();
    }
}

fn parse_args() -> Options {
    let mut opts = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--screenshot" => {
                opts.screenshot = args.next().map(PathBuf::from);
                opts.demo = true;
            }
            "--demo" => opts.demo = true,
            "--view" => opts.view = args.next(),
            "--minimized" => opts.minimized = true,
            // Preview of the Android phone layout on the PC.
            "--mobile" => opts.mobile = true,
            // Phone preview width in points (e.g. 340 for a narrow phone).
            "--mobile-width" => opts.mobile_width = args.next().and_then(|w| w.parse().ok()),
            _ => {}
        }
    }
    opts
}

/// `--install` / `--uninstall`: the built-in per-user installer.
fn run_installer(args: &[String]) -> Option<i32> {
    use lancc::install;
    let quiet = args.iter().any(|a| a == "--quiet");
    if args.iter().any(|a| a == "--install") {
        // Options chosen in the setup program.
        let desktop = !args.iter().any(|a| a == "--no-desktop-shortcut");
        let startup = args.iter().any(|a| a == "--start-with-windows");
        return Some(match install::install_with(&lancc::platform::current_exe(), desktop) {
            Ok(dest) => {
                if startup {
                    let _ = lancc::platform::set_launch_at_startup(true, &dest);
                }
                if !quiet {
                    install::message_box(
                        "LAN Command Chat is installed.\n\nYou'll find it in the Start menu and on your desktop. It will open now.\n\nThe first time it runs, Windows may ask whether to allow it on your network: choose \"Allow\".",
                        false,
                    );
                    let _ = std::process::Command::new(&dest).spawn();
                }
                0
            }
            Err(e) => {
                if !quiet {
                    install::message_box(&format!("Installation didn't finish:\n\n{e}"), false);
                }
                1
            }
        });
    }
    if args.iter().any(|a| a == "--uninstall") {
        if !quiet && !install::message_box("Remove LAN Command Chat from this PC?\n\nYour message history is kept.", true) {
            return Some(0);
        }
        return Some(match install::uninstall() {
            Ok(()) => {
                if !quiet {
                    install::message_box(
                        "LAN Command Chat was removed.\n\nYour message history is still in your AppData\\Roaming\\LAN Command Chat folder; delete it if you don't need it.",
                        false,
                    );
                }
                0
            }
            Err(e) => {
                if !quiet {
                    install::message_box(&format!("Uninstall didn't finish:\n\n{e}"), false);
                }
                1
            }
        });
    }
    None
}

/// `--update-self`: this copy is the new program in a temp file; replace the installed one.
fn run_self_update() -> i32 {
    use lancc::install;

    let dest = install::installed_exe();
    let free = |p: &std::path::Path| !p.exists() || std::fs::OpenOptions::new().write(true).open(p).is_ok();
    // The old copy releases its file before it stops holding the "one copy only" mutex.
    let wait = |secs: u64| {
        let until = Instant::now() + Duration::from_secs(secs);
        while (!free(&dest) || lancc::tray::copy_running()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(250));
        }
        free(&dest) && !lancc::tray::copy_running()
    };

    if !wait(20) {
        // Still open after 20 s: end it. This copy runs from a different file name.
        let _ = lancc::platform::hidden_command("taskkill")
            .args(["/F", "/IM", install::EXE_NAME])
            .status();
        if !wait(5) {
            install::message_box(
                "LAN Command Chat is still open, so the update couldn't finish.\n\nClose it (also from the taskbar) and try again.",
                false,
            );
            return 1;
        }
    }

    // Quietly, keeping the desktop shortcut as it is (there if it exists, absent if not).
    match install::install_with(&lancc::platform::current_exe(), install::desktop_shortcut_exists()) {
        Ok(dest) => {
            let _ = std::process::Command::new(dest).arg("--after-update").spawn();
            0
        }
        Err(e) => {
            install::message_box(&format!("The update didn't finish:\n\n{e}"), false);
            1
        }
    }
}

fn main() -> eframe::Result<()> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // A release with only the program .exe: replace the installed copy before anything else.
    if raw.iter().any(|a| a == "--update-self") {
        std::process::exit(run_self_update());
    }
    // An invisible copy checking one way of drawing the window (see gpu_check).
    if let Some(code) = gpu_check::check_main(&raw) {
        std::process::exit(code);
    }
    // The administrator helper that plays remote mouse and keyboard in administrator windows.
    if let Some(code) = lancc::admin_input::helper_main(&raw) {
        std::process::exit(code);
    }
    if let Some(code) = run_installer(&raw) {
        std::process::exit(code);
    }
    let opts = parse_args();
    let shot = opts.screenshot.is_some();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(lancc::APP_NAME)
        .with_app_id("lan-command-chat")
        .with_inner_size(if opts.mobile { [opts.mobile_width.unwrap_or(400.0), 820.0] } else { [1280.0, 800.0] })
        .with_min_inner_size(if opts.mobile { [300.0, 480.0] } else { [860.0, 560.0] })
        .with_icon(ui::theme::app_icon())
        .with_drag_and_drop(true);
    if shot {
        // Don't take focus from whatever the person is doing; on Windows stay behind other windows.
        viewport = viewport.with_active(false);
        #[cfg(windows)]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }

    // How to draw the window on this PC: Direct3D 12, Vulkan or OpenGL, the first that works
    // (checked safely in an invisible copy the first time, then remembered). A log of the start
    // goes to %LOCALAPPDATA%\LAN Command Chat\startup.log; errors and crashes show a message.
    // Sample-data runs (screenshots, demo) skip all that and never touch the person's folders.
    let quiet = opts.demo || shot;
    // Already running (perhaps hidden in the notification area)? Show that one instead.
    if !quiet && lancc::tray::signal_running_copy() {
        if !after_update(&raw) && !gpu_restart(&raw) {
            return Ok(());
        }
        // Started by the setup after an update, or by the program after a graphics failure: the old
        // copy may still be closing. Wait for it, then take over, so this one doesn't quit and
        // leave no copy running.
        let until = Instant::now() + Duration::from_secs(20);
        while lancc::tray::copy_running() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(250));
        }
        if lancc::tray::copy_running() || lancc::tray::signal_running_copy() {
            return Ok(());
        }
    }
    let mode = if quiet {
        None
    } else {
        let dir = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir()).join(lancc::APP_NAME);
        gpu_check::start(lancc::APP_NAME, lancc::VERSION, Some(dir.join("startup.log")), false);
        gpu_check::restart_on_gpu_failure();
        Some(gpu_check::choose(&lancc::platform::current_exe(), &dir.join("drawing.txt"), lancc::VERSION))
    };
    let created = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let run = |mode: Option<gpu_check::Mode>| {
        let (opts, created) = (opts.clone(), created.clone());
        let native = gpu_check::native_options(mode, viewport.clone());
        eframe::run_native(
            lancc::APP_NAME,
            native,
            Box::new(move |cc| {
                created.store(true, std::sync::atomic::Ordering::SeqCst);
                if std::env::var_os("LANCC_SIMULATE_GPU_PANIC").is_some() {
                    cc.egui_ctx.add_plugin(SimulateGpuPanic(0));
                }
                Ok(Box::new(App::new(cc, opts)))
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
        && !shot
    {
        gpu_check::log(&format!("the window couldn't be opened: {e}"));
        lancc::install::message_box(
            &format!(
                "LAN Command Chat couldn't open its window on this PC: the graphics card didn't answer ({e}).\n\nUpdating the graphics card driver from Windows Update or the PC maker's site usually fixes it."
            ),
            false,
        );
    }
    result
}

#[cfg(test)]
mod tests {
    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn gpu_restart_flag() {
        assert!(super::gpu_restart(&args(&["--gpu-restart"])));
        assert!(super::gpu_restart(&args(&["--demo", "--gpu-restart"])));
        assert!(!super::gpu_restart(&args(&["--after-update"])));
    }

    #[test]
    fn after_update_flag() {
        assert!(super::after_update(&args(&["--after-update"])));
        assert!(super::after_update(&args(&["--minimized", "--after-update"])));
        assert!(!super::after_update(&args(&["--minimized"])));
        assert!(!super::after_update(&[]));
    }
}
