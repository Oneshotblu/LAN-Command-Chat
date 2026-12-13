//! Opening the window safely on any PC (used by the program and by its setup).
//!
//! The window can be drawn three ways: Direct3D 12 or Vulkan (both through wgpu), or OpenGL (glow).
//! Old or faulty graphics drivers (early Intel HD drivers, for example) can crash a program while it
//! sets up drawing, before anything appears, so it just seems not to start. Therefore, the first
//! time a version starts, it tries the ways one by one in a separate, invisible copy of itself
//! (`--gpu-check <way>`): the first that draws a few frames without trouble is used and remembered.
//!
//! Everything is written to a small log file. If the program still stops with an error or a crash,
//! a message says so and where the log is, and the next start uses the next way.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A way of drawing the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Dx12,
    Vulkan,
    OpenGl,
}

/// Tried in this order.
pub const ORDER: [Mode; 3] = [Mode::Dx12, Mode::Vulkan, Mode::OpenGl];

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Dx12 => "dx12",
            Mode::Vulkan => "vulkan",
            Mode::OpenGl => "opengl",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        ORDER.into_iter().find(|m| m.name() == s.trim())
    }

    fn next(self) -> Option<Mode> {
        let i = ORDER.iter().position(|m| *m == self)?;
        ORDER.get(i + 1).copied()
    }
}

/// Window options that draw with `mode` (None = the default: wgpu with any backend).
pub fn native_options(mode: Option<Mode>, viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    let backend = match mode {
        Some(Mode::Dx12) => Some("dx12"),
        Some(Mode::Vulkan) => Some("vulkan"),
        _ => None,
    };
    // egui-wgpu reads WGPU_BACKEND while the options are made; it's removed again right after, so
    // programs started from here don't get it.
    if let Some(b) = backend {
        unsafe { std::env::set_var("WGPU_BACKEND", b) };
    }
    let renderer = if mode == Some(Mode::OpenGl) { eframe::Renderer::Glow } else { eframe::Renderer::Wgpu };
    let options = eframe::NativeOptions { viewport, renderer, ..Default::default() };
    if backend.is_some() {
        unsafe { std::env::remove_var("WGPU_BACKEND") };
    }
    options
}

// ------------------------------------------------------------------------ log

struct State {
    log: Option<PathBuf>,
    /// Where the chosen way is remembered, the program's fingerprint, and the way in use.
    cache: Option<PathBuf>,
    stamp: String,
    mode: Option<Mode>,
    /// No message boxes (screenshots, tests).
    quiet: bool,
    app: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Add a line to the log (if there is one).
pub fn log(line: &str) {
    let path = match STATE.try_lock() {
        Ok(g) => g.as_ref().and_then(|s| s.log.clone()),
        Err(_) => None,
    };
    if let Some(p) = path
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p)
    {
        let t = START.get().map(|s| s.elapsed().as_secs_f32()).unwrap_or(0.0);
        let _ = writeln!(f, "{t:7.2}s  {line}");
    }
}

/// Start the log, and the messages for errors and crashes. `quiet`: no message boxes.
pub fn start(app: &str, version: &str, log_path: Option<PathBuf>, quiet: bool) {
    START.get_or_init(Instant::now);
    if let Some(p) = &log_path {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Keep it small: the previous log moves aside once it's large.
        if std::fs::metadata(p).is_ok_and(|m| m.len() > 256 * 1024) {
            let _ = std::fs::rename(p, p.with_extension("old.log"));
        }
    }
    *STATE.lock().unwrap() =
        Some(State { log: log_path, cache: None, stamp: String::new(), mode: None, quiet, app: app.to_string() });
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    log(&format!("==== {app} {version} starting (unix time {secs}) on {} ====", windows_version()));
    install_handlers();
}

fn log_path() -> Option<PathBuf> {
    STATE.try_lock().ok().and_then(|g| g.as_ref().and_then(|s| s.log.clone()))
}

fn is_quiet() -> bool {
    STATE.try_lock().map(|g| g.as_ref().is_none_or(|s| s.quiet)).unwrap_or(true)
}

fn app_name() -> String {
    STATE.try_lock().ok().and_then(|g| g.as_ref().map(|s| s.app.clone())).unwrap_or_else(|| "LAN Command Chat".into())
}

/// A message box (true = OK / Yes).
pub fn message(text: &str) {
    #[cfg(windows)]
    {
        let caption = app_name();
        win::message_box(text, &caption);
    }
    #[cfg(not(windows))]
    let _ = text;
}

fn windows_version() -> String {
    #[cfg(windows)]
    {
        let (major, minor, build) = win::version();
        format!("Windows {major}.{minor} build {build}")
    }
    #[cfg(not(windows))]
    {
        std::env::consts::OS.to_string()
    }
}

// -------------------------------------------------------------- choosing a way

/// The way to draw the window on this PC: remembered from an earlier start of this same program
/// file, or found now by trying each way in an invisible copy of the program.
pub fn choose(exe: &Path, cache: &Path, version: &str) -> Mode {
    let stamp = std::fs::metadata(exe)
        .map(|m| {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            format!("{version}/{}/{t}", m.len())
        })
        .unwrap_or_else(|_| version.to_string());
    let remembered = std::fs::read_to_string(cache)
        .ok()
        .and_then(|s| s.trim().rsplit_once(' ').and_then(|(st, m)| (st == stamp).then(|| Mode::parse(m)).flatten()));
    let mode = match remembered {
        Some(m) => {
            log(&format!("drawing with {} (found working before)", m.name()));
            m
        }
        None => {
            let (mut found, mut software) = (None, None);
            for m in ORDER {
                let t = Instant::now();
                match try_mode(exe, m) {
                    // Drawing on the processor: only if no way gives real graphics hardware.
                    Ok(info) if info.contains(SOFTWARE_TAG) => {
                        log(&format!("check {}: works but only on the processor ({info})", m.name()));
                        software.get_or_insert(m);
                    }
                    Ok(info) => {
                        log(&format!("check {}: works in {:.1}s ({info})", m.name(), t.elapsed().as_secs_f32()));
                        found = Some(m);
                        break;
                    }
                    Err(why) => log(&format!("check {}: doesn't work: {why}", m.name())),
                }
            }
            if found.is_none() && software.is_some() {
                log("software drawing: uses the processor");
            }
            let m = found.or(software).unwrap_or_else(|| {
                log("no way passed the check: trying Direct3D 12 anyway");
                Mode::Dx12
            });
            let _ = std::fs::write(cache, format!("{stamp} {}", m.name()));
            m
        }
    };
    if let Ok(mut g) = STATE.lock()
        && let Some(s) = g.as_mut()
    {
        s.cache = Some(cache.to_path_buf());
        s.stamp = stamp;
        s.mode = Some(mode);
    }
    mode
}

/// The way in use didn't work after all: remember the next one for the next start.
/// False when there is no next way (or nothing is remembered).
pub fn give_up_on_current() -> bool {
    let (cache, stamp, mode) = match STATE.try_lock() {
        Ok(g) => match g.as_ref() {
            Some(s) => (s.cache.clone(), s.stamp.clone(), s.mode),
            None => return false,
        },
        Err(_) => return false,
    };
    if let (Some(cache), Some(next)) = (cache, mode.and_then(Mode::next)) {
        let _ = std::fs::write(cache, format!("{stamp} {}", next.name()));
        log(&format!("next start draws with {}", next.name()));
        return true;
    }
    false
}

/// Every way failed: forget the remembered one, so the next start checks them all again.
fn forget_choice() {
    if let Ok(g) = STATE.try_lock()
        && let Some(c) = g.as_ref().and_then(|s| s.cache.as_ref())
    {
        let _ = std::fs::remove_file(c);
    }
}

/// Run `exe --gpu-check <way>` and wait (at most 12 s) for it to say it could draw.
fn try_mode(exe: &Path, m: Mode) -> Result<String, String> {
    let mut child = std::process::Command::new(exe)
        .args(["--gpu-check", m.name()])
        .env_remove("WGPU_BACKEND")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("couldn't start the check: {e}"))?;
    let until = Instant::now() + Duration::from_secs(12);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(40)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("no answer within 12 s".into());
            }
        }
    };
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_string(&mut out);
    }
    let out = out.trim().replace(['\r', '\n'], " | ");
    if status.success() && out.contains("drew") {
        Ok(out)
    } else {
        let code = status.code().map(|c| format!("{:#010X}", c as u32)).unwrap_or_else(|| "?".into());
        Err(format!("exit code {code}{}{out}", if out.is_empty() { "" } else { ": " }))
    }
}

/// `--gpu-check <way>`: open a tiny window far off the screen, drawn that way, draw a few frames,
/// say so and quit. Crashes stay silent (no Windows error dialog): the exit code tells.
pub fn check_main(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some("--gpu-check") {
        return None;
    }
    let Some(mode) = args.get(1).and_then(|s| Mode::parse(s)) else { return Some(2) };
    #[cfg(windows)]
    win::silent_crashes();
    // Tests: pretend this way crashes the driver.
    #[cfg(all(windows, debug_assertions))]
    if std::env::var("LANCC_GPU_CHECK_CRASH").is_ok_and(|v| v == mode.name()) {
        win::crash_now();
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title("LAN Command Chat graphics check")
        .with_inner_size([96.0, 64.0])
        .with_position([-20000.0, -20000.0])
        .with_decorations(false)
        .with_taskbar(false)
        .with_active(false);
    let result = eframe::run_native(
        "lancc-graphics-check",
        native_options(Some(mode), viewport),
        Box::new(|cc| {
            let mut out = std::io::stdout();
            if let Some(rs) = &cc.wgpu_render_state {
                let i = rs.adapter.get_info();
                let tag = if i.device_type == eframe::wgpu::DeviceType::Cpu { SOFTWARE_TAG } else { "" };
                let _ = writeln!(out, "{} via {:?} ({:?}, driver {} {}){tag}", i.name, i.backend, i.device_type, i.driver, i.driver_info);
            }
            if let Some(gl) = &cc.gl {
                use eframe::glow::HasContext;
                let (r, v) = unsafe { (gl.get_parameter_string(eframe::glow::RENDERER), gl.get_parameter_string(eframe::glow::VERSION)) };
                let tag = if gl_is_software(&r) { SOFTWARE_TAG } else { "" };
                let _ = writeln!(out, "{r} via OpenGL {v}{tag}");
            }
            let _ = out.flush();
            Ok(Box::new(Probe { frames: 0 }))
        }),
    );
    match result {
        Ok(()) => Some(4),
        Err(e) => {
            println!("error: {e}");
            Some(3)
        }
    }
}

/// Added by the check copy to its answer when the drawing would run on the processor.
const SOFTWARE_TAG: &str = " [software]";

/// OpenGL renderers that draw on the processor.
fn gl_is_software(renderer: &str) -> bool {
    let r = renderer.to_lowercase();
    ["gdi generic", "llvmpipe", "swiftshader", "microsoft basic render"].iter().any(|w| r.contains(w))
}

struct Probe {
    frames: u32,
}

impl eframe::App for Probe {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frames += 1;
        ui.label("check");
        if self.frames >= 3 {
            println!("drew {} frames", self.frames);
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
        ui.ctx().request_repaint();
    }
}

// --------------------------------------------------------- errors and crashes

const RESTART_FLAG: &str = "--gpu-restart";
/// A graphics failure within this long of a `--gpu-restart` start means the same way keeps failing.
const RESTART_WINDOW_SECS: u64 = 60;
static RESTART_ON_GPU_FAILURE: AtomicBool = AtomicBool::new(false);

/// Make a graphics failure restart the program by itself (the setup that shares this file doesn't).
pub fn restart_on_gpu_failure() {
    RESTART_ON_GPU_FAILURE.store(true, Ordering::SeqCst);
}

/// Words in a panic message, and crates a panic can come from, that mean the graphics card failed
/// (a driver reset or update makes wgpu lose the device and egui-wgpu panic).
const GPU_WORDS: [&str; 8] = ["staging buffer", "device lost", "device is lost", "parent device", "surface", "validation error", "out of memory", "wgpu"];
const GPU_CRATES: [&str; 6] = ["egui-wgpu", "wgpu", "wgpu-core", "wgpu-hal", "glow", "egui_glow"];

/// Is this panic the graphics card's fault? `location_file` is the source file the panic came from.
pub fn is_gpu_failure(msg: &str, location_file: Option<&str>) -> bool {
    let m = msg.to_lowercase();
    if GPU_WORDS.iter().any(|w| m.contains(w)) {
        return true;
    }
    // A folder named like the crate, with or without its version ("egui-wgpu-0.37.0").
    let in_crate = |part: &str| {
        GPU_CRATES.iter().any(|k| {
            part == *k || part.strip_prefix(k).and_then(|r| r.strip_prefix('-')).is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        })
    };
    location_file.is_some_and(|f| f.to_lowercase().split(['/', '\\']).any(in_crate))
}

#[derive(Debug, PartialEq, Eq)]
pub enum GpuAction {
    /// Start again the same way.
    Restart,
    /// It failed again right after a restart: start again with the next way of drawing.
    TryNextWay,
}

/// What to do about a graphics failure: `restarted` = this run was itself started by a restart.
pub fn gpu_failure_action(restarted: bool, secs_since_start: u64) -> GpuAction {
    if restarted && secs_since_start < RESTART_WINDOW_SECS { GpuAction::TryNextWay } else { GpuAction::Restart }
}

/// Start this program again (same arguments, window visible, marked as a restart) and report if it started.
fn restart_app() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args = std::env::args().skip(1).filter(|a| a != RESTART_FLAG && a != "--minimized").chain([RESTART_FLAG.to_string()]);
    std::process::Command::new(exe).args(args).spawn().is_ok()
}

fn install_handlers() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown error".into());
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("?").to_string();
        log(&format!("ERROR (panic) in thread {name}: {what} at {at}"));
        previous(info);
        // Only the main thread's errors end the program.
        if name == "main" && !is_quiet() {
            let details = log_path().map(|p| format!("\n\nDetails are in:\n{}", p.display())).unwrap_or_default();
            let mut text = format!("{} stopped because of an error:\n\n{what}", app_name());
            if RESTART_ON_GPU_FAILURE.load(Ordering::SeqCst) && is_gpu_failure(&what, info.location().map(|l| l.file())) {
                let restarted = std::env::args().any(|a| a == RESTART_FLAG);
                let secs = START.get().map_or(u64::MAX, |s| s.elapsed().as_secs());
                let action = gpu_failure_action(restarted, secs);
                log(&format!("the graphics card failed: {action:?}"));
                if action == GpuAction::Restart || give_up_on_current() {
                    if restart_app() {
                        log("starting again");
                        std::process::exit(0);
                    }
                    log("couldn't start again");
                } else {
                    log("no way of drawing is left");
                    forget_choice();
                    text = format!(
                        "The graphics driver stopped responding several times. Update or reinstall the graphics card driver, then start {} again.",
                        app_name()
                    );
                }
            }
            message(&format!("{text}{details}"));
        }
    }));
    #[cfg(windows)]
    win::catch_crashes();
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[repr(C)]
    struct ExceptionRecord {
        code: u32,
        flags: u32,
        record: *mut ExceptionRecord,
        address: *mut c_void,
        nparams: u32,
        info: [usize; 15],
    }

    #[repr(C)]
    struct ExceptionPointers {
        record: *mut ExceptionRecord,
        context: *mut c_void,
    }

    type Filter = unsafe extern "system" fn(*const ExceptionPointers) -> i32;

    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(f: Option<Filter>) -> Option<Filter>;
        fn SetErrorMode(mode: u32) -> u32;
        fn GetModuleHandleExW(flags: u32, addr: *const c_void, module: *mut *mut c_void) -> i32;
        fn GetModuleFileNameW(module: *mut c_void, buf: *mut u16, len: u32) -> u32;
        #[cfg(debug_assertions)]
        fn RaiseException(code: u32, flags: u32, nargs: u32, args: *const usize);
    }

    /// Tests only: an access violation, like a faulty driver's.
    #[cfg(debug_assertions)]
    pub fn crash_now() {
        unsafe { RaiseException(0xC000_0005, 0, 0, std::ptr::null()) };
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
    }

    pub fn message_box(text: &str, caption: &str) {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide(caption));
        // MB_OK | MB_ICONWARNING | MB_SETFOREGROUND
        unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), 0x30 | 0x0001_0000) };
    }

    pub fn version() -> (u32, u32, u32) {
        let mut v = OsVersionInfo { size: std::mem::size_of::<OsVersionInfo>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
        unsafe { RtlGetVersion(&mut v) };
        (v.major, v.minor, v.build)
    }

    /// The file name of the program part (DLL) that holds `addr`.
    fn module_of(addr: *const c_void) -> String {
        unsafe {
            let mut m = std::ptr::null_mut();
            // FROM_ADDRESS | UNCHANGED_REFCOUNT
            if GetModuleHandleExW(0x4 | 0x2, addr, &mut m) == 0 {
                return "an unknown part".into();
            }
            let mut buf = [0u16; 260];
            let n = GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) as usize;
            let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
            path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string()
        }
    }

    /// Graphics drivers' files (Intel, NVIDIA, AMD) and Windows' drawing libraries.
    fn is_graphics(module: &str) -> bool {
        let m = module.to_ascii_lowercase();
        ["ig", "nvd3d", "nvwgf", "nvogl", "nvoglv", "atio", "atidx", "amdx", "amdvlk", "aticfx", "d3d12", "d3d11", "dxgi", "vulkan", "opengl32", "dxcore", "d3dcompiler"]
            .iter()
            .any(|p| m.starts_with(p))
    }

    unsafe extern "system" fn on_crash(p: *const ExceptionPointers) -> i32 {
        let (code, addr) = unsafe {
            match p.as_ref().and_then(|p| p.record.as_ref()) {
                Some(r) => (r.code, r.address as *const c_void),
                None => (0, std::ptr::null()),
            }
        };
        let module = module_of(addr);
        let graphics = is_graphics(&module);
        super::log(&format!("CRASH: exception {code:#010X} in {module}{}", if graphics { " (graphics)" } else { "" }));
        super::give_up_on_current();
        // Not for a stack overflow (too little room left to show anything).
        if code != 0xC000_00FD && !super::is_quiet() {
            let why = if graphics {
                format!("in {module}, a part of the graphics card driver")
            } else {
                format!("in {module}")
            };
            let log = super::log_path().map(|p| format!("\n\nDetails are in:\n{}", p.display())).unwrap_or_default();
            message_box(
                &format!(
                    "{} stopped unexpectedly (error {code:#X} {why}).\n\nStart it again: it will draw its window another way. If it keeps happening, update the graphics card driver (Windows Update, or the PC maker's site).{log}",
                    super::app_name()
                ),
                &super::app_name(),
            );
        }
        1 // EXCEPTION_EXECUTE_HANDLER: end the program
    }

    pub fn catch_crashes() {
        unsafe { SetUnhandledExceptionFilter(Some(on_crash)) };
    }

    unsafe extern "system" fn quiet_crash(_: *const ExceptionPointers) -> i32 {
        1
    }

    /// For the check copy: no Windows error dialogs, a crash just ends it.
    pub fn silent_crashes() {
        unsafe {
            // SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX
            SetErrorMode(0x0001 | 0x0002 | 0x8000);
            SetUnhandledExceptionFilter(Some(quiet_crash));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ways_parse_and_follow_each_other() {
        for m in ORDER {
            assert_eq!(Mode::parse(m.name()), Some(m));
        }
        assert_eq!(Mode::Dx12.next(), Some(Mode::Vulkan));
        assert_eq!(Mode::Vulkan.next(), Some(Mode::OpenGl));
        assert_eq!(Mode::OpenGl.next(), None);
        assert_eq!(Mode::parse("metal"), None);
    }

    /// Real invisible checks (`cargo test -- --ignored`): a way that crashes is skipped, the choice
    /// is remembered, and giving up on it moves to the next way.
    #[cfg(windows)]
    #[test]
    #[ignore = "opens small invisible windows"]
    fn a_way_that_crashes_is_skipped_and_the_choice_is_remembered() {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("lan_command_chat.exe");
        assert!(exe.is_file(), "build the program first");
        let dir = std::env::temp_dir().join(format!("lancc-gpu-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (log, cache) = (dir.join("startup.log"), dir.join("drawing.txt"));
        start("test", "0", Some(log.clone()), true);
        unsafe { std::env::set_var("LANCC_GPU_CHECK_CRASH", "dx12") };
        let m = choose(&exe, &cache, "0");
        unsafe { std::env::remove_var("LANCC_GPU_CHECK_CRASH") };
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("check dx12: doesn't work: exit code 0xC0000005"), "{text}");
        assert_ne!(m, Mode::Dx12, "{text}");
        let t = Instant::now();
        assert_eq!(choose(&exe, &cache, "0"), m, "remembered");
        assert!(t.elapsed() < Duration::from_millis(200), "no new check");
        give_up_on_current();
        assert_eq!(choose(&exe, &cache, "0"), m.next().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn graphics_failures_are_told_from_other_panics() {
        // The message that closed the app on the AMD PC.
        assert!(is_gpu_failure("Failed to create staging buffer for index data. Index count: 15906", None));
        assert!(is_gpu_failure("Parent device is lost", None));
        assert!(is_gpu_failure("Surface Timeout", None));
        assert!(is_gpu_failure("Validation Error in Queue::submit", None));
        assert!(!is_gpu_failure("index out of bounds: the len is 3 but the index is 5", Some("src/ui/chat.rs")));
        assert!(!is_gpu_failure("called `Option::unwrap()` on a `None` value", None));
        for f in [
            r"C:\Users\x\.cargo\registry\src\index.crates.io-1\egui-wgpu-0.37.0\src\renderer.rs",
            "/home/x/.cargo/registry/src/index.crates.io-1/wgpu-hal-30.0.2/src/dx12/device.rs",
            "registry/src/x/wgpu-core-30.0.2/src/device/queue.rs",
            "registry/src/x/glow-0.17.0/src/native.rs",
            "registry/src/x/egui_glow-0.37.0/src/painter.rs",
            "registry/src/x/wgpu-30.0.2/src/api/queue.rs",
        ] {
            assert!(is_gpu_failure("something broke", Some(f)), "{f}");
        }
        for f in ["src/ui/app.rs", "registry/src/x/egui-winit-0.37.0/src/lib.rs", "registry/src/x/egui-0.37.0/src/context.rs", "registry/src/x/wgpu-extras-1.0.0/lib.rs"] {
            assert!(!is_gpu_failure("something broke", Some(f)), "{f}");
        }
    }

    #[test]
    fn a_second_failure_right_after_a_restart_changes_the_way() {
        assert_eq!(gpu_failure_action(false, 3), GpuAction::Restart);
        assert_eq!(gpu_failure_action(false, 0), GpuAction::Restart);
        assert_eq!(gpu_failure_action(true, 0), GpuAction::TryNextWay);
        assert_eq!(gpu_failure_action(true, 59), GpuAction::TryNextWay);
        assert_eq!(gpu_failure_action(true, 60), GpuAction::Restart);
        assert_eq!(gpu_failure_action(true, 3600), GpuAction::Restart);
    }

    #[test]
    fn software_opengl_renderers_are_recognised() {
        assert!(gl_is_software("GDI Generic"));
        assert!(gl_is_software("llvmpipe (LLVM 15.0.7, 256 bits)"));
        assert!(gl_is_software("Google SwiftShader"));
        assert!(gl_is_software("Microsoft Basic Render Driver"));
        assert!(!gl_is_software("NVIDIA GeForce RTX 4070 SUPER/PCIe/SSE2"));
        assert!(!gl_is_software("AMD Radeon(TM) Graphics"));
    }

    #[test]
    fn options_draw_the_chosen_way_without_leaving_the_setting_behind() {
        let o = native_options(Some(Mode::OpenGl), egui::ViewportBuilder::default());
        assert_eq!(o.renderer, eframe::Renderer::Glow);
        let o = native_options(Some(Mode::Vulkan), egui::ViewportBuilder::default());
        assert_eq!(o.renderer, eframe::Renderer::Wgpu);
        assert!(std::env::var("WGPU_BACKEND").is_err());
    }
}
