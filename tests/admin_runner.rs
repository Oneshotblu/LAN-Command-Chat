//! "Run as admin": the PowerShell runner (started here without elevation, hidden) runs
//! queued commands one after another, makes later commands wait, refuses commands that
//! weren't signed by this app session, skips stale ones, and can't be started twice.

#![cfg(windows)]

mod common;

use std::time::{Duration, Instant};

use lancc::admin_shell::{AdminShell, enqueue, key_id, runner_alive, write_runner};

fn wait_until(secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn queued_commands_run_in_order_and_only_when_signed() {
    let dir = common::temp_dir("admin").join("admin-queue");
    let shell = AdminShell::new(dir.clone());
    let script = write_runner(&dir).unwrap();
    let mut child = lancc::platform::hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .args(["-Queue"])
        .arg(&dir)
        .args(["-Secret", &shell.key_hex()])
        .spawn()
        .expect("powershell");

    assert!(wait_until(30, || runner_alive(&dir)), "runner started and holds its lock");
    assert!(wait_until(10, || std::fs::read_to_string(dir.join("runner.key")).map(|k| k.trim() == key_id(shell.key())).unwrap_or(false)));

    let out = dir.parent().unwrap().join("out.txt");
    let forged = dir.parent().unwrap().join("forged.txt");
    let stale = dir.parent().unwrap().join("stale.txt");
    let p = |f: &std::path::Path| f.display().to_string().replace('\'', "''");

    // The first command takes a while; the second is queued meanwhile and must wait.
    let now = lancc::now_ms();
    enqueue(&dir, shell.key(), "Build Server", &format!("Start-Sleep -Milliseconds 900\nSet-Content -Path '{}' -Value 'one'", p(&out)), now).unwrap();
    enqueue(&dir, shell.key(), "Build Server", &format!("Add-Content -Path '{}' -Value 'two'", p(&out)), now + 1).unwrap();
    // Not signed with this session's key: refused.
    enqueue(&dir, b"some-other-program-key-000000000", "Intruder", &format!("Set-Content -Path '{}' -Value 'x'", p(&forged)), now + 2).unwrap();
    // Waited too long: skipped.
    enqueue(&dir, shell.key(), "Build Server", &format!("Set-Content -Path '{}' -Value 'x'", p(&stale)), now - 11 * 60 * 1000).unwrap();

    assert!(
        wait_until(30, || std::fs::read_to_string(&out).map(|s| s.lines().count() == 2).unwrap_or(false)),
        "both commands ran"
    );
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(text.lines().collect::<Vec<_>>(), ["one", "two"], "second command waited for the first");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!forged.exists(), "unsigned command refused");
    assert!(!stale.exists(), "stale command skipped");
    assert_eq!(std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().ends_with(".cmd.txt")).count(), 0, "queue emptied");

    // A second runner can't start while the first one is open.
    let mut second = lancc::platform::hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .args(["-Queue"])
        .arg(&dir)
        .args(["-Secret", &shell.key_hex()])
        .spawn()
        .unwrap();
    assert!(wait_until(20, || second.try_wait().ok().flatten().is_some()), "second runner exits by itself");

    let _ = child.kill();
    let _ = child.wait();
    assert!(wait_until(10, || !runner_alive(&dir)), "lock released when the window closes");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}
