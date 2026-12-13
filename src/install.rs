//! A lightweight, per-user installer built into the program itself — no admin
//! rights and no extra tools needed:
//!
//! * `"LAN Command Chat.exe" --install` copies the program to
//!   `%LOCALAPPDATA%\Programs\LAN Command Chat`, adds Start menu and desktop
//!   shortcuts and an entry in Windows Settings › Apps (so it can be uninstalled
//!   like any other app);
//! * `--uninstall` removes all of that again. Message history is kept unless the
//!   person deletes `%APPDATA%\LAN Command Chat` themselves.
//!
//! Setting `LANCC_INSTALL_DIR` installs somewhere else; `LANCC_INSTALL_DRYRUN=1`
//! only copies the program and writes the shortcut into that folder (used to try
//! the installer without changing Windows settings).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use crate::platform::hidden_command;
use crate::APP_NAME;

const UNINSTALL_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\LANCommandChat";
/// File name of the installed program.
pub const EXE_NAME: &str = "LAN Command Chat.exe";

fn dry_run() -> bool {
    std::env::var("LANCC_INSTALL_DRYRUN").is_ok_and(|v| v == "1")
}

/// Where the program is installed for the current user.
pub fn install_dir() -> PathBuf {
    if let Ok(d) = std::env::var("LANCC_INSTALL_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    base.join("Programs").join(APP_NAME)
}

/// Full path of the installed program.
pub fn installed_exe() -> PathBuf {
    install_dir().join(EXE_NAME)
}

/// Is the running program the installed copy?
pub fn running_installed_copy() -> bool {
    let cur = crate::platform::current_exe();
    same_file(&cur, &installed_exe())
}

/// Is the program installed for this user (whether or not this is that copy)?
pub fn is_installed() -> bool {
    installed_exe().exists()
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}

fn start_menu_link() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join("Microsoft\\Windows\\Start Menu\\Programs").join(format!("{APP_NAME}.lnk")))
}

fn desktop_link() -> Option<PathBuf> {
    std::env::var("USERPROFILE").ok().map(|u| PathBuf::from(u).join("Desktop").join(format!("{APP_NAME}.lnk")))
}

/// Is the desktop shortcut there? A self-update keeps it as it is.
pub fn desktop_shortcut_exists() -> bool {
    desktop_link().is_some_and(|l| l.exists())
}

pub(crate) fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Create a Windows shortcut (.lnk).
pub fn create_shortcut(link: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let dir = target.parent().unwrap_or(Path::new("."));
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({});$s.TargetPath={};$s.WorkingDirectory={};$s.IconLocation={};$s.Description={};$s.Save()",
        ps_quote(&link.to_string_lossy()),
        ps_quote(&target.to_string_lossy()),
        ps_quote(&dir.to_string_lossy()),
        ps_quote(&format!("{},0", target.display())),
        ps_quote("Chat, commands and screenshots between PCs on your local network"),
    );
    let st = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .status()
        .context("starting PowerShell")?;
    if !st.success() || !link.exists() {
        return Err(anyhow!("couldn't create the shortcut {}", link.display()));
    }
    Ok(())
}

fn reg_add(name: &str, kind: &str, value: &str) -> Result<()> {
    let st = hidden_command("reg.exe")
        .args(["add", UNINSTALL_KEY, "/v", name, "/t", kind, "/d", value, "/f"])
        .status()?;
    if !st.success() {
        return Err(anyhow!("couldn't register the app with Windows"));
    }
    Ok(())
}

/// Install (or update) the program for the current user. Returns the installed path.
pub fn install(source_exe: &Path) -> Result<PathBuf> {
    install_with(source_exe, true)
}

/// Like [`install`]; `desktop_shortcut` = false leaves the desktop alone (and removes an old shortcut).
pub fn install_with(source_exe: &Path, desktop_shortcut: bool) -> Result<PathBuf> {
    let dir = install_dir();
    let dest = dir.join(EXE_NAME);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    if !same_file(source_exe, &dest) {
        // Replacing a running copy fails; tell the person plainly.
        std::fs::copy(source_exe, &dest)
            .map_err(|e| anyhow!("couldn't copy the program (is LAN Command Chat still open?): {e}"))?;
    }
    let guide = source_exe.parent().map(|p| p.join("USER-GUIDE.md"));
    if let Some(g) = guide.filter(|g| g.exists()) {
        let _ = std::fs::copy(g, dir.join("USER-GUIDE.md"));
    }

    if dry_run() {
        create_shortcut(&dir.join(format!("{APP_NAME}.lnk")), &dest)?;
        return Ok(dest);
    }

    if let Some(l) = start_menu_link() {
        create_shortcut(&l, &dest)?;
    }
    if let Some(l) = desktop_link() {
        if desktop_shortcut {
            let _ = create_shortcut(&l, &dest);
        } else {
            let _ = std::fs::remove_file(l);
        }
    }
    let exe = dest.display().to_string();
    let size_kb = std::fs::metadata(&dest).map(|m| m.len() / 1024).unwrap_or(0);
    reg_add("DisplayName", "REG_SZ", APP_NAME)?;
    reg_add("DisplayVersion", "REG_SZ", crate::VERSION)?;
    reg_add("Publisher", "REG_SZ", APP_NAME)?;
    reg_add("DisplayIcon", "REG_SZ", &format!("{exe},0"))?;
    reg_add("InstallLocation", "REG_SZ", &dir.display().to_string())?;
    reg_add("UninstallString", "REG_SZ", &format!("\"{exe}\" --uninstall"))?;
    reg_add("QuietUninstallString", "REG_SZ", &format!("\"{exe}\" --uninstall --quiet"))?;
    reg_add("NoModify", "REG_DWORD", "1")?;
    reg_add("NoRepair", "REG_DWORD", "1")?;
    reg_add("EstimatedSize", "REG_DWORD", &size_kb.to_string())?;
    Ok(dest)
}

/// Remove shortcuts, the Apps entry, the startup entry and (after exit) the program folder.
/// Message history in `%APPDATA%\LAN Command Chat` is kept.
pub fn uninstall() -> Result<()> {
    let dir = install_dir();
    if dry_run() {
        let _ = std::fs::remove_file(dir.join(format!("{APP_NAME}.lnk")));
    } else {
        for l in [start_menu_link(), desktop_link()].into_iter().flatten() {
            let _ = std::fs::remove_file(l);
        }
        let _ = crate::platform::set_launch_at_startup(false, &installed_exe());
        let _ = hidden_command("reg.exe").args(["delete", UNINSTALL_KEY, "/f"]).status();
        let _ = hidden_command("reg.exe")
            .args(["delete", "HKCU\\Software\\Classes\\AppUserModelId\\LANCommandChat.Desktop", "/f"])
            .status();
        // The administrator-helper task: Windows may refuse this without administrator permission, and then it stays.
        let _ = hidden_command("schtasks.exe")
            .args(["/delete", "/tn", &crate::admin_input::task_name(&installed_exe()), "/f"])
            .status();
    }
    // The running program can't delete itself: remove the folder a moment after we exit.
    if dir.exists() {
        let cmd = format!("/c ping 127.0.0.1 -n 3 >nul & rmdir /s /q \"{}\"", dir.display());
        let mut c = hidden_command("cmd.exe");
        #[cfg(windows)]
        {
            // cmd.exe has its own quoting rules: pass the line exactly as written.
            use std::os::windows::process::CommandExt;
            c.raw_arg(&cmd);
        }
        #[cfg(not(windows))]
        c.arg(&cmd);
        c.spawn().context("scheduling removal")?;
    }
    Ok(())
}

/// Show a simple Windows message box. `yes_no` returns whether "Yes" was chosen.
pub fn message_box(text: &str, yes_no: bool) -> bool {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, MessageBoxW};
        let w = |s: &str| -> Vec<u16> { std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect() };
        let (t, c) = (w(text), w(APP_NAME));
        let style = if yes_no { MB_YESNO | MB_ICONQUESTION } else { MB_OK | MB_ICONINFORMATION };
        MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), style) == IDYES
    }
    #[cfg(not(windows))]
    {
        println!("{text}");
        !yes_no
    }
}
