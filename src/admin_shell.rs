//! "Run as admin": received commands run in a PowerShell window opened as administrator.
//!
//! The first time, the app opens one administrator PowerShell (Windows shows its own
//! permission prompt). That window runs a small runner script that takes commands from
//! a queue folder **one after another**: if a command is still running, new ones wait
//! their turn. Every command is shown in the window before it runs.
//!
//! Safety:
//! * the person confirms every command in the app first (showing who sent it);
//! * each queued command carries an HMAC made with a random key that only this app
//!   session and its runner know, so other programs can't slip commands in;
//! * commands older than 10 minutes are not run;
//! * the runner holds a lock file while it's open, so the app knows it's there even
//!   while a long command is running, and a second runner can't start.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use sha2::{Digest, Sha256};

/// Commands waiting longer than this are discarded by the runner.
pub const MAX_AGE_MS: i64 = 10 * 60 * 1000;

const LOCK_FILE: &str = "runner.lock";
const KEY_FILE: &str = "runner.key";

/// HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// Default queue folder: `%LOCALAPPDATA%\LAN Command Chat\admin-queue`.
pub fn default_queue_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    base.join(crate::APP_NAME).join("admin-queue")
}

/// The PowerShell runner (kept ASCII-only for Windows PowerShell 5.1).
pub const RUNNER_PS1: &str = r#"param([string]$Queue, [string]$Secret)
$ErrorActionPreference = 'Continue'
try { $Host.UI.RawUI.WindowTitle = 'LAN Command Chat - Administrator PowerShell' } catch {}
New-Item -ItemType Directory -Force -Path $Queue | Out-Null
$lockPath = Join-Path $Queue 'runner.lock'
try {
    $lock = [System.IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
} catch {
    Write-Host 'Another LAN Command Chat administrator PowerShell is already open. Use that window.' -ForegroundColor Yellow
    Start-Sleep -Seconds 4
    exit
}
$key = New-Object byte[] ($Secret.Length / 2)
for ($i = 0; $i -lt $key.Length; $i++) { $key[$i] = [Convert]::ToByte($Secret.Substring($i * 2, 2), 16) }
$sha = [System.Security.Cryptography.SHA256]::Create()
$keyId = ($sha.ComputeHash($key) | ForEach-Object { $_.ToString('x2') }) -join ''
Set-Content -Path (Join-Path $Queue 'runner.key') -Value $keyId -Encoding Ascii
$hmac = New-Object System.Security.Cryptography.HMACSHA256 (,$key)
function Get-Mac([string]$text) { ($hmac.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($text)) | ForEach-Object { $_.ToString('x2') }) -join '' }
Write-Host 'LAN Command Chat - administrator PowerShell' -ForegroundColor Cyan
Write-Host 'Commands you choose to run from the chat appear here and run one after another.' -ForegroundColor DarkGray
Write-Host 'Close this window to stop.' -ForegroundColor DarkGray
$waiting = $true
while ($true) {
    $files = @(Get-ChildItem -Path $Queue -Filter '*.cmd.txt' -ErrorAction SilentlyContinue | Sort-Object Name)
    if ($files.Count -eq 0) {
        if (-not $waiting) { Write-Host ''; Write-Host 'Waiting for commands from LAN Command Chat...' -ForegroundColor DarkGray; $waiting = $true }
        Start-Sleep -Milliseconds 400
        continue
    }
    $waiting = $false
    foreach ($f in $files) {
        try { $text = [System.IO.File]::ReadAllText($f.FullName, [System.Text.Encoding]::UTF8) } catch { continue }
        Remove-Item -LiteralPath $f.FullName -Force -ErrorAction SilentlyContinue
        $nl = $text.IndexOf("`n")
        if ($nl -lt 0) { continue }
        $parts = $text.Substring(0, $nl).Trim().Split(' ')
        $body = $text.Substring($nl + 1)
        if ($parts.Count -ne 4 -or $parts[0] -ne 'LANCC1') { continue }
        $mac = Get-Mac ($parts[2] + ' ' + $parts[3] + "`n" + $body)
        if ($mac -ne $parts[1]) { Write-Host 'Ignored a command that did not come from LAN Command Chat.' -ForegroundColor Red; continue }
        $now = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        if (($now - [int64]$parts[2]) -gt 600000) { Write-Host 'Skipped a command that waited more than 10 minutes.' -ForegroundColor Yellow; continue }
        $from = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($parts[3]))
        Write-Host ''
        Write-Host ('>> From ' + $from + '  (' + (Get-Date -Format 'HH:mm:ss') + ')') -ForegroundColor Yellow
        foreach ($line in $body -split "`n") { Write-Host ('PS> ' + $line.TrimEnd("`r")) -ForegroundColor Gray }
        try {
            . ([ScriptBlock]::Create($body)) | Out-Host
            Write-Host '[done]' -ForegroundColor Green
        } catch {
            Write-Host $_ -ForegroundColor Red
            Write-Host '[failed]' -ForegroundColor Red
        }
    }
}
"#;

/// Is a runner window open on this queue? (It holds the lock file open while it runs.)
pub fn runner_alive(dir: &Path) -> bool {
    let lock = dir.join(LOCK_FILE);
    if !lock.exists() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Opening with no sharing fails while the runner holds it.
        match std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&lock) {
            Ok(_) => false,
            Err(e) => e.raw_os_error() == Some(32), // ERROR_SHARING_VIOLATION
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Fingerprint of a key (what the runner writes to `runner.key`).
pub fn key_id(key: &[u8]) -> String {
    crate::crypto::to_hex(&Sha256::digest(key))
}

/// Put a command in the queue. Returns the queued file.
pub fn enqueue(dir: &Path, key: &[u8], from: &str, command: &str, now_ms: i64) -> Result<PathBuf> {
    use base64::Engine as _;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let from_b64 = base64::engine::general_purpose::STANDARD.encode(from.as_bytes());
    let body = command.replace("\r\n", "\n");
    let signed = format!("{now_ms} {from_b64}\n{body}");
    let mac = crate::crypto::to_hex(&hmac_sha256(key, signed.as_bytes()));
    let content = format!("LANCC1 {mac} {now_ms} {from_b64}\n{body}");
    // Names sort in arrival order; write to a temporary name, then rename (never half-read).
    let name = format!("{now_ms:015}-{}.cmd.txt", uuid::Uuid::new_v4().simple());
    let tmp = dir.join(format!("{name}.part"));
    std::fs::write(&tmp, content.as_bytes())?;
    let dest = dir.join(&name);
    std::fs::rename(&tmp, &dest)?;
    Ok(dest)
}

/// Write the runner script next to the queue.
pub fn write_runner(dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.parent().unwrap_or(dir).join("admin-runner.ps1");
    std::fs::write(&path, RUNNER_PS1)?;
    Ok(path)
}

/// What happened when a command was handed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The administrator PowerShell is open: the command is queued and runs in turn.
    Queued,
    /// A new administrator PowerShell was started (after the Windows prompt).
    Started,
}

/// The app's handle on its administrator PowerShell.
pub struct AdminShell {
    pub dir: PathBuf,
    key: Vec<u8>,
    launched_at: Option<std::time::Instant>,
}

impl Default for AdminShell {
    fn default() -> Self {
        Self::new(default_queue_dir())
    }
}

impl AdminShell {
    pub fn new(dir: PathBuf) -> AdminShell {
        let mut key = Vec::with_capacity(32);
        key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
        key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
        AdminShell { dir, key, launched_at: None }
    }

    /// Queue a command and make sure an administrator PowerShell is there to run it.
    pub fn run(&mut self, from: &str, command: &str) -> Result<Outcome> {
        let alive = runner_alive(&self.dir);
        if alive {
            // A window from an earlier app session can't check our commands.
            let theirs = std::fs::read_to_string(self.dir.join(KEY_FILE)).unwrap_or_default();
            if theirs.trim() != key_id(&self.key) {
                return Err(anyhow!(
                    "An administrator PowerShell from an earlier session of LAN Command Chat is still open. Close that window and try again."
                ));
            }
        }
        let file = enqueue(&self.dir, &self.key, from, command, crate::now_ms())?;
        // Just launched and still waiting for the Windows prompt? Then it's queued.
        let starting = self.launched_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(90));
        if alive || starting {
            return Ok(Outcome::Queued);
        }
        if let Err(e) = self.launch() {
            let _ = std::fs::remove_file(&file);
            return Err(e);
        }
        Ok(Outcome::Started)
    }

    /// Open the administrator PowerShell (Windows asks for permission).
    fn launch(&mut self) -> Result<()> {
        let script = write_runner(&self.dir)?;
        let _ = std::fs::remove_file(self.dir.join(KEY_FILE));
        let args = format!(
            "-NoProfile -ExecutionPolicy Bypass -File \"{}\" -Queue \"{}\" -Secret {}",
            script.display(),
            self.dir.display(),
            crate::crypto::to_hex(&self.key)
        );
        crate::platform::run_elevated_visible("powershell.exe", &args)
            .map_err(|_| anyhow!("Windows didn't give administrator permission, so nothing was run."))?;
        self.launched_at = Some(std::time::Instant::now());
        Ok(())
    }

    /// For tests: run the runner without elevation, hidden.
    #[doc(hidden)]
    pub fn key_hex(&self) -> String {
        crate::crypto::to_hex(&self.key)
    }

    #[doc(hidden)]
    pub fn key(&self) -> &[u8] {
        &self.key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231() {
        // RFC 4231 test case 2
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(crate::crypto::to_hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn queued_commands_are_signed_and_ordered() {
        let dir = std::env::temp_dir().join(format!("lancc-adminq-{}", uuid::Uuid::new_v4().simple()));
        let key = b"0123456789abcdef0123456789abcdef";
        let a = enqueue(&dir, key, "Build Server", "Get-Service WAS\r\niisreset", 1000).unwrap();
        let b = enqueue(&dir, key, "Build Server", "whoami", 2000).unwrap();
        assert!(a.file_name() < b.file_name(), "files sort in arrival order");
        let text = std::fs::read_to_string(&a).unwrap();
        let (head, body) = text.split_once('\n').unwrap();
        assert_eq!(body, "Get-Service WAS\niisreset");
        let parts: Vec<&str> = head.split(' ').collect();
        assert_eq!(parts[0], "LANCC1");
        let signed = format!("{} {}\n{}", parts[2], parts[3], body);
        assert_eq!(parts[1], crate::crypto::to_hex(&hmac_sha256(key, signed.as_bytes())));
        assert!(!runner_alive(&dir));
        let _ = std::fs::remove_dir_all(dir);
    }
}
