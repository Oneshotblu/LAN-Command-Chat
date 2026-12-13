//! Remote control inside administrator windows.
//!
//! Windows doesn't let a normal program send mouse and keyboard to a window that runs as
//! administrator (UIPI): with such a window in front, remote control just stops working. With the
//! person's permission the app starts a second copy of itself as administrator that does only one
//! thing: it receives the viewer's mouse and keyboard from the app through a private pipe and plays
//! them. It ends as soon as the app closes the pipe (the app closes, the option is turned off, or
//! the sharing that needed it ends).
//!
//! The Windows prompt: turning the option on registers a scheduled task (this user, highest
//! privileges, no trigger) with one prompt; from then on the app starts the helper by running that
//! task, with no prompt, also when the program starts. Never at start-up does it ask Windows for
//! permission: without the task it just reports [`State::Refused`]. Without the task, the red
//! bar's button still starts the helper with a prompt (`--input-helper`), for that sharing only.
//!
//! Safety:
//! * the pipe has a random name, exists before the helper starts and only administrator
//!   processes may open it (see `STRICT_PIPE_SDDL`), so no normal program can pose as the helper;
//! * the helper proves itself to the app with a random secret (on its command line, or, when
//!   started by the task, in a one-time file the helper deletes as soon as it has read it);
//! * the helper only plays mouse and keyboard events; it never runs commands or opens files.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use anyhow::{Result, anyhow};

use crate::remote::InputEvent;

/// The helper's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Not running.
    Off,
    /// Waiting for the Windows prompt / the helper to connect.
    Starting,
    /// Running: remote control works in administrator windows too.
    On,
    /// The last start didn't work (no task at start-up, the prompt was refused, or the helper didn't answer).
    Refused,
}

const PIPE_PREFIX: &str = r"\\.\pipe\lancc-input-";

/// Only processes running as administrator (or the system) may open the pipe: normal programs,
/// even of the same user, can't connect to it, read from it or change its permissions.
const STRICT_PIPE_SDDL: &str = "D:P(A;;GA;;;BA)(A;;GA;;;SY)(A;;RC;;;OW)";

/// Events waiting for the helper; more than this means it stopped reading (then it's dropped).
const QUEUE: usize = 512;

static STATE: AtomicU8 = AtomicU8::new(0);
/// Bumped by every start and stop, so a start that finishes after a stop is thrown away.
/// Changed and checked only while holding [`PIPE`].
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The queue to the helper's writer thread (dropping it closes the pipe, and the helper ends).
static PIPE: Mutex<Option<crossbeam_channel::Sender<Vec<u8>>>> = Mutex::new(None);

fn code(s: State) -> u8 {
    match s {
        State::Off => 0,
        State::Starting => 1,
        State::On => 2,
        State::Refused => 3,
    }
}

fn set(s: State) {
    STATE.store(code(s), Ordering::SeqCst);
}

pub fn state() -> State {
    match STATE.load(Ordering::SeqCst) {
        1 => State::Starting,
        2 => State::On,
        3 => State::Refused,
        _ => State::Off,
    }
}

/// Remote control currently reaches administrator windows.
pub fn running() -> bool {
    state() == State::On
}

/// Start the helper from a click (the red bar): through the scheduled task when it's there,
/// otherwise Windows asks for permission. Returns at once (the prompt is answered on a background
/// thread, so the app never freezes while it's showing).
pub fn start() {
    start_inner(|n, s| if task_ready() { launch_task(n, s) } else { launch_elevated(n, s) }, Some(STRICT_PIPE_SDDL));
}

/// Start the helper when the program starts: never asks Windows for anything. Without the
/// scheduled task the state becomes [`State::Refused`] (the settings then offer to set it up again).
pub fn start_at_launch() {
    start_inner(
        |n, s| if task_ready() { launch_task(n, s) } else { Err(anyhow!("the administrator task isn't set up")) },
        Some(STRICT_PIPE_SDDL),
    );
}

/// Turn the option on: register the scheduled task if it's missing (one Windows prompt), then start.
pub fn enable() {
    start_inner(
        |n, s| {
            if !task_ready() {
                register_task()?;
            }
            launch_task(n, s)
        },
        Some(STRICT_PIPE_SDDL),
    );
}

/// Turn the option off: end the helper and remove the scheduled task (one Windows prompt, and only
/// if the task exists).
pub fn disable() {
    stop();
    std::thread::spawn(|| {
        if task_ready() {
            let _ = crate::platform::run_elevated("schtasks.exe", &format!("/delete /tn \"{}\" /f", this_task()));
        }
    });
}

/// [`start`] with another way to launch the helper and the default pipe permissions (tests run
/// it without the Windows prompt, as a normal program).
pub fn start_with(launch: impl FnOnce(&str, &str) -> Result<Launched> + Send + 'static) {
    start_inner(launch, None);
}

fn start_inner(launch: impl FnOnce(&str, &str) -> Result<Launched> + Send + 'static, sddl: Option<&'static str>) {
    let generation = {
        let _guard = PIPE.lock().unwrap();
        // Only from "not running": a second click while Windows is asking does nothing.
        let from_off = STATE.compare_exchange(code(State::Off), code(State::Starting), Ordering::SeqCst, Ordering::SeqCst);
        let from_refused =
            || STATE.compare_exchange(code(State::Refused), code(State::Starting), Ordering::SeqCst, Ordering::SeqCst);
        if from_off.is_err() && from_refused().is_err() {
            return;
        }
        GENERATION.fetch_add(1, Ordering::SeqCst) + 1
    };
    std::thread::Builder::new()
        .name("lancc-admin-input".into())
        .spawn(move || {
            let result = connect(launch, sddl);
            let mut guard = PIPE.lock().unwrap();
            if GENERATION.load(Ordering::SeqCst) != generation {
                return; // stopped (or restarted) meanwhile: dropping the pipe ends the helper
            }
            match result {
                Ok(pipe) => {
                    let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(QUEUE);
                    // The writer: the only place that may wait on the helper, never the caller.
                    std::thread::Builder::new()
                        .name("lancc-admin-input-writer".into())
                        .spawn(move || {
                            let mut pipe = pipe;
                            for line in rx {
                                if pipe.write_all(&line).and_then(|_| pipe.flush()).is_err() {
                                    break;
                                }
                            }
                            // The helper is gone (or we stopped): forget it, unless a newer one runs.
                            let mut guard = PIPE.lock().unwrap();
                            if GENERATION.load(Ordering::SeqCst) == generation {
                                guard.take();
                                set(State::Off);
                            }
                        })
                        .ok();
                    *guard = Some(tx);
                    set(State::On);
                }
                Err(_) => set(State::Refused),
            }
        })
        .ok();
}

/// End the helper (it exits when its pipe closes).
pub fn stop() {
    let mut guard = PIPE.lock().unwrap();
    GENERATION.fetch_add(1, Ordering::SeqCst);
    guard.take();
    set(State::Off);
}

/// Play one input event: through the helper when it runs, otherwise directly.
pub fn inject(ev: &InputEvent) {
    if !send(ev) {
        crate::remote::inject(ev);
    }
}

/// Hand one event to the helper (never waits). False = no helper, or it stopped taking events
/// (then it's dropped and the event is for the caller to play).
pub fn send(ev: &InputEvent) -> bool {
    let mut guard = PIPE.lock().unwrap();
    let Some(tx) = guard.as_ref() else { return false };
    let mut line = serde_json::to_vec(ev).unwrap_or_default();
    line.push(b'\n');
    if tx.try_send(line).is_ok() {
        return true;
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    guard.take();
    set(State::Off);
    false
}

/// What a launcher started (used to notice a helper that quits before connecting).
pub struct Launched {
    /// Has the helper process already ended? (None = can't tell.)
    pub exited: Box<dyn Fn() -> Option<bool> + Send>,
}

/// Create the pipe, launch the helper, wait for it and check its secret. Waiting is limited: if the
/// helper quits or 30 s go by, the waiting (connect or read) is cancelled.
fn connect(launch: impl FnOnce(&str, &str) -> Result<Launched>, sddl: Option<&str>) -> Result<std::fs::File> {
    let name = format!("{PIPE_PREFIX}{}", uuid::Uuid::new_v4().simple());
    let secret = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let server = pipe::Server::create(&name, sddl)?;
    let launched = launch(&name, &secret)?;
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let canceller = pipe::Canceller::for_this_thread();
    {
        let done = done.clone();
        std::thread::spawn(move || {
            let t = std::time::Instant::now();
            let mut give_up = false;
            while !done.load(Ordering::SeqCst) {
                give_up = give_up || t.elapsed() > std::time::Duration::from_secs(30) || (launched.exited)() == Some(true);
                if give_up {
                    canceller.cancel(); // again until the waiting thread notices
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        });
    }
    let result = (|| -> Result<std::fs::File> {
        let file = server.accept()?;
        let mut hello = Vec::new();
        let mut byte = [0u8; 1];
        while hello.len() < 200 {
            match (&file).read(&mut byte)? {
                0 => break,
                _ if byte[0] == b'\n' => break,
                _ => hello.push(byte[0]),
            }
        }
        if String::from_utf8_lossy(&hello).trim() != secret {
            return Err(anyhow!("the helper didn't answer"));
        }
        Ok(file)
    })();
    done.store(true, Ordering::SeqCst);
    result
}

/// The helper's side: say the secret, then play every event that arrives until the pipe closes.
pub fn serve<S: Read + Write>(mut stream: S, secret: &str, mut play: impl FnMut(&InputEvent)) -> i32 {
    if stream.write_all(format!("{secret}\n").as_bytes()).and_then(|_| stream.flush()).is_err() {
        return 1;
    }
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return 0, // the app closed the pipe
            Ok(_) => {
                if let Ok(ev) = serde_json::from_slice::<InputEvent>(&line) {
                    play(&ev);
                }
            }
        }
    }
}

/// `--input-helper <pipe> <secret>` or `--input-helper-task` (pipe and secret from the hand-off
/// file): run as the helper, as administrator.
pub fn helper_main(args: &[String]) -> Option<i32> {
    let given = match args.first().map(String::as_str)? {
        "--input-helper" => args.get(1).zip(args.get(2)).map(|(a, b)| (a.clone(), b.clone())),
        "--input-helper-task" => take_handoff(&handoff_path()),
        _ => return None,
    };
    let Some((name, secret)) = given else { return Some(2) };
    // Only ever the app's own pipe: the helper opens nothing else.
    let id = name.strip_prefix(PIPE_PREFIX).unwrap_or("");
    if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(2);
    }
    #[cfg(windows)]
    crate::platform::make_dpi_aware();
    let Ok(pipe) = std::fs::OpenOptions::new().read(true).write(true).open(&name) else { return Some(1) };
    Some(serve(pipe, &secret, crate::remote::inject))
}

/// Where the app leaves the pipe name and secret for the helper the task starts: a file in this
/// user's own folder (`%LOCALAPPDATA%\LAN Command Chat`), because the task's command line is fixed.
fn handoff_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    base.join(crate::APP_NAME).join("input-helper.txt")
}

fn write_handoff(path: &Path, name: &str, secret: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{name}\n{secret}\n"))?;
    Ok(())
}

/// The helper's side: read the pipe name and secret and delete the file (they're used once). A file
/// older than two minutes is a leftover and counts for nothing.
fn take_handoff(path: &Path) -> Option<(String, String)> {
    let fresh = std::fs::metadata(path).and_then(|m| m.modified()).ok()?.elapsed().is_ok_and(|e| e.as_secs() < 120);
    let text = std::fs::read_to_string(path).ok();
    let _ = std::fs::remove_file(path);
    let text = text.filter(|_| fresh)?;
    let mut lines = text.lines();
    Some((lines.next()?.to_string(), lines.next()?.to_string()))
}

/// Name of the scheduled task for this copy of the program. The program's path is in the name, so a
/// task made for one copy never starts another copy.
pub fn task_name(exe: &Path) -> String {
    use sha2::{Digest, Sha256};
    let hash = crate::crypto::to_hex(&Sha256::digest(exe.to_string_lossy().to_lowercase().as_bytes()));
    format!("{} input helper {}", crate::APP_NAME, &hash[..8])
}

fn this_task() -> String {
    task_name(&crate::platform::current_exe())
}

fn schtasks(args: &[&str]) -> bool {
    crate::platform::hidden_command("schtasks.exe").args(args).output().is_ok_and(|o| o.status.success())
}

/// Is the scheduled task for this copy of the program there? (Any user can ask; it never prompts.)
fn task_ready() -> bool {
    schtasks(&["/query", "/tn", &this_task()])
}

/// The PowerShell that registers the task: this user, highest privileges, no trigger (it only runs
/// when asked), no time limit, also on battery. Everything is in the command line, so nothing
/// else (no file) can change what the elevated PowerShell does.
fn register_script(exe: &str, user: &str, task: &str) -> String {
    use crate::install::ps_quote;
    format!(
        "Register-ScheduledTask -TaskName {} -Force -Action (New-ScheduledTaskAction -Execute {} -Argument '--input-helper-task') \
         -Principal (New-ScheduledTaskPrincipal -UserId {} -LogonType Interactive -RunLevel Highest) \
         -Settings (New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances Parallel -ExecutionTimeLimit (New-TimeSpan -Seconds 0))",
        ps_quote(task),
        ps_quote(exe),
        ps_quote(user)
    )
}

/// Register the task (Windows asks once) and wait for it to appear.
fn register_task() -> Result<()> {
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) => format!("{d}\\{u}"),
        (_, Ok(u)) => u,
        _ => return Err(anyhow!("unknown user name")),
    };
    let script = register_script(&crate::platform::current_exe().to_string_lossy(), &user, &this_task());
    crate::platform::run_elevated("powershell.exe", &format!("-NoProfile -NonInteractive -Command \"{script}\""))?;
    // Windows only says the prompt was accepted and PowerShell started: wait until the task exists.
    for _ in 0..40 {
        if task_ready() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err(anyhow!("the administrator task wasn't created"))
}

/// Start the helper by running the task (no prompt), after leaving it the pipe name and secret.
fn launch_task(name: &str, secret: &str) -> Result<Launched> {
    let file = handoff_path();
    write_handoff(&file, name, secret)?;
    if !schtasks(&["/run", "/tn", &this_task()]) {
        let _ = std::fs::remove_file(&file);
        return Err(anyhow!("couldn't run the administrator task"));
    }
    Ok(Launched { exited: Box::new(|| None) })
}

/// Start `this program --input-helper …` as administrator (Windows shows its prompt).
fn launch_elevated(name: &str, secret: &str) -> Result<Launched> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
        use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_HIDE};
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let exe = wide(&crate::platform::current_exe().to_string_lossy());
        let verb = wide("runas");
        let params = wide(&format!("--input-helper \"{name}\" {secret}"));
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = exe.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE as i32;
        // Let the Windows prompt come to the front (the click came from the always-on-top bar).
        AllowSetForegroundWindow(ASFW_ANY);
        if ShellExecuteExW(&mut info) == 0 {
            return Err(anyhow!("Windows didn't give administrator permission."));
        }
        let process = info.hProcess as usize;
        if process == 0 {
            return Ok(Launched { exited: Box::new(|| None) });
        }
        struct Proc(usize);
        impl Drop for Proc {
            fn drop(&mut self) {
                unsafe { CloseHandle(self.0 as HANDLE) };
            }
        }
        let p = Proc(process);
        Ok(Launched { exited: Box::new(move || Some(WaitForSingleObject(p.0 as HANDLE, 0) == WAIT_OBJECT_0)) })
    }
    #[cfg(not(windows))]
    {
        let _ = (name, secret);
        Err(anyhow!("only available on Windows"))
    }
}

/// The app's end of the pipe (Windows named pipe).
mod pipe {
    use anyhow::{Result, anyhow};

    pub struct Server {
        #[cfg(windows)]
        handle: usize,
    }

    impl Server {
        /// A new pipe that only this app can own (one instance, local only). `sddl`: who may open
        /// it (None = the Windows default).
        pub fn create(name: &str, sddl: Option<&str>) -> Result<Server> {
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, LocalFree};
                use windows_sys::Win32::Security::Authorization::{
                    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
                };
                use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
                use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
                use windows_sys::Win32::System::Pipes::{
                    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
                };
                let mut sd = std::ptr::null_mut();
                if let Some(sddl) = sddl {
                    let w: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
                    if ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
                        return Err(anyhow!("couldn't set the pipe's permissions"));
                    }
                }
                let sa = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: sd,
                    bInheritHandle: 0,
                };
                let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
                let h = CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    64 * 1024,
                    64 * 1024,
                    0,
                    if sd.is_null() { std::ptr::null() } else { &sa },
                );
                if !sd.is_null() {
                    LocalFree(sd as _);
                }
                if h == INVALID_HANDLE_VALUE || h.is_null() {
                    return Err(anyhow!("couldn't create the pipe"));
                }
                Ok(Server { handle: h as usize })
            }
            #[cfg(not(windows))]
            {
                let _ = (name, sddl);
                Err(anyhow!("only available on Windows"))
            }
        }

        /// Wait until the helper connects; the pipe then works like a file.
        pub fn accept(self) -> Result<std::fs::File> {
            #[cfg(windows)]
            unsafe {
                use std::os::windows::io::FromRawHandle;
                use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, GetLastError};
                use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
                let h = self.handle;
                std::mem::forget(self);
                // From here the File owns (and closes) the handle.
                let file = std::fs::File::from_raw_handle(h as _);
                if ConnectNamedPipe(h as _, std::ptr::null_mut()) == 0 && GetLastError() != ERROR_PIPE_CONNECTED {
                    return Err(anyhow!("the helper didn't connect"));
                }
                Ok(file)
            }
            #[cfg(not(windows))]
            {
                Err(anyhow!("only available on Windows"))
            }
        }
    }

    #[cfg(windows)]
    impl Drop for Server {
        fn drop(&mut self) {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle as _) };
        }
    }

    /// Ends a wait (connect or read) another thread is stuck in.
    pub struct Canceller {
        #[cfg(windows)]
        thread: usize,
    }

    impl Canceller {
        pub fn for_this_thread() -> Canceller {
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_TERMINATE};
                Canceller { thread: OpenThread(THREAD_TERMINATE, 0, GetCurrentThreadId()) as usize }
            }
            #[cfg(not(windows))]
            Canceller {}
        }

        pub fn cancel(&self) {
            #[cfg(windows)]
            if self.thread != 0 {
                unsafe { windows_sys::Win32::System::IO::CancelSynchronousIo(self.thread as _) };
            }
        }
    }

    #[cfg(windows)]
    impl Drop for Canceller {
        fn drop(&mut self) {
            if self.thread != 0 {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(self.thread as _) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_says_its_secret_then_plays_every_event() {
        struct Duplex {
            input: std::io::Cursor<Vec<u8>>,
            output: Vec<u8>,
        }
        impl Read for Duplex {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.input.read(b)
            }
        }
        impl Write for Duplex {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.output.write(b)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut wire = Vec::new();
        for ev in [InputEvent::Move { x: 0.5, y: 0.25 }, InputEvent::Text { text: "dir\n".into() }] {
            wire.extend(serde_json::to_vec(&ev).unwrap());
            wire.push(b'\n');
        }
        wire.extend(b"not json\n");
        let mut d = Duplex { input: std::io::Cursor::new(wire), output: Vec::new() };
        let mut got = Vec::new();
        assert_eq!(serve(&mut d, "s3cret", |e| got.push(e.clone())), 0);
        assert_eq!(d.output, b"s3cret\n");
        assert_eq!(got, vec![InputEvent::Move { x: 0.5, y: 0.25 }, InputEvent::Text { text: "dir\n".into() }]);
    }

    #[test]
    fn only_the_apps_own_pipe_is_accepted() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(helper_main(&a(&["--other"])), None);
        assert_eq!(helper_main(&a(&["--input-helper"])), Some(2));
        assert_eq!(helper_main(&a(&["--input-helper", r"C:\Windows\win.ini", "x"])), Some(2));
        assert_eq!(helper_main(&a(&["--input-helper", r"\\.\pipe\lancc-input-..\..\x", "x"])), Some(2));
    }

    #[test]
    fn the_task_is_named_after_the_program_path_and_registered_from_the_command_line_alone() {
        let a = task_name(Path::new(r"C:\Users\x\AppData\Local\Programs\LAN Command Chat\LAN Command Chat.exe"));
        assert!(a.starts_with("LAN Command Chat input helper "));
        assert_eq!(a, task_name(Path::new(r"c:\users\x\appdata\local\programs\lan command chat\lan command chat.exe")));
        assert_ne!(a, task_name(Path::new(r"C:\Users\x\Desktop\LAN Command Chat.exe")));

        let s = register_script(r"C:\Users\o'neil\app.exe", r"PC\o'neil", &a);
        assert!(s.contains(r"-Execute 'C:\Users\o''neil\app.exe' -Argument '--input-helper-task'"));
        assert!(s.contains("-UserId 'PC\\o''neil'") && s.contains("-RunLevel Highest"));
        assert!(!s.contains("-Trigger") && !s.contains('"'), "no trigger, and safe inside -Command \"...\"");
    }

    #[test]
    fn the_handoff_file_is_read_once_and_only_while_fresh() {
        let dir = std::env::temp_dir().join(format!("lancc-handoff-{}", uuid::Uuid::new_v4().simple()));
        let file = dir.join("sub").join("input-helper.txt");
        write_handoff(&file, "pipe-name", "s3cret").unwrap();
        assert_eq!(take_handoff(&file), Some(("pipe-name".into(), "s3cret".into())));
        assert!(!file.exists(), "deleted once read");
        assert_eq!(take_handoff(&file), None);

        write_handoff(&file, "pipe-name", "s3cret").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(old).unwrap();
        assert_eq!(take_handoff(&file), None, "a leftover is ignored");
        assert!(!file.exists());

        std::fs::write(&file, "only-one-line\n").unwrap();
        assert_eq!(take_handoff(&file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole path through a real Windows pipe, with the helper on a thread instead of an
    /// administrator process (no Windows prompt in tests).
    #[cfg(windows)]
    #[test]
    fn events_reach_the_helper_through_the_pipe_and_it_ends_with_the_pipe() {
        let (tx, rx) = std::sync::mpsc::channel::<InputEvent>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<i32>();
        start_with(move |name, secret| {
            let (name, secret) = (name.to_string(), secret.to_string());
            std::thread::spawn(move || {
                let pipe = std::fs::OpenOptions::new().read(true).write(true).open(&name).unwrap();
                let tx = tx.clone();
                let code = serve(pipe, &secret, move |e| {
                    let _ = tx.send(e.clone());
                });
                let _ = done_tx.send(code);
            });
            Ok(Launched { exited: Box::new(|| None) })
        });
        let t = std::time::Instant::now();
        while state() == State::Starting && t.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(state(), State::On);
        assert!(remote_blocker_text_ok());
        let ev = InputEvent::Key { vk: 0x41, ctrl: true, shift: false, alt: false, win: false };
        assert!(send(&ev));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), ev);
        stop();
        assert_eq!(done_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), 0, "the helper ends with the pipe");
        assert!(!send(&ev), "nothing to send to once stopped");
        assert_eq!(state(), State::Off);
    }

    /// A helper that never connects, or connects and never answers, can't leave the start hanging.
    #[cfg(windows)]
    #[test]
    fn a_helper_that_never_comes_or_never_answers_is_given_up() {
        let t = std::time::Instant::now();
        assert!(connect(|_, _| Ok(Launched { exited: Box::new(|| Some(true)) }), None).is_err());
        let silent: std::sync::Arc<Mutex<Option<std::fs::File>>> = Default::default();
        let keep = silent.clone();
        let r = connect(
            move |name, _| {
                *keep.lock().unwrap() = Some(std::fs::OpenOptions::new().read(true).write(true).open(name)?);
                Ok(Launched { exited: Box::new(|| Some(true)) })
            },
            None,
        );
        assert!(r.is_err());
        assert!(silent.lock().unwrap().is_some(), "it did connect");
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "given up quickly: {:?}", t.elapsed());
    }

    /// The real helper's pipe can't be opened by normal programs (only by administrator ones).
    #[cfg(windows)]
    #[test]
    fn normal_programs_cant_open_the_helpers_pipe() {
        let name = format!("{PIPE_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let _server = pipe::Server::create(&name, Some(STRICT_PIPE_SDDL)).unwrap();
        let r = std::fs::OpenOptions::new().read(true).write(true).open(&name);
        if crate::platform::running_as_admin() {
            assert!(r.is_ok(), "administrators may");
        } else {
            assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        }
    }

    #[cfg(windows)]
    fn remote_blocker_text_ok() -> bool {
        // With the helper on, an administrator window in front no longer blocks control.
        crate::platform::remote_blocker().is_none_or(|t| !t.contains("administrator"))
    }
}
