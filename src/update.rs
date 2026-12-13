//! Update checking from GitHub releases.
//!
//! Self-contained module (becomes `lancc::update`). Only `serde_json` and
//! `sha2` are used; nothing here panics.

use sha2::{Digest, Sha256};

pub const RELEASES_API: &str =
    "https://api.github.com/repos/Oneshotblu/LAN-Command-Chat/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/Oneshotblu/LAN-Command-Chat/releases";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// lowercase hex, if GitHub gave one
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// e.g. (1, 0, 10)
    pub version: (u32, u32, u32),
    pub page: String,
    pub notes: String,
    /// The Windows setup (LAN-Command-Chat-Setup-X.Y.Z.exe), if any.
    pub setup: Option<Asset>,
    /// The program itself (LAN-Command-Chat-X.Y.Z.exe), if any.
    pub program: Option<Asset>,
    /// The Android app (LAN-Command-Chat-X.Y.Z.apk), if any.
    pub apk: Option<Asset>,
}

/// "1.0.10" / "v1.0.10" / "1.0.10-beta" -> (1,0,10); anything else -> None.
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let s = s.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let a = parts.next()?.parse::<u32>().ok()?;
    let b = parts.next()?.parse::<u32>().ok()?;
    let c = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

/// The version in an asset name: "LAN-Command-Chat-Setup-1.0.10.exe" or
/// "LAN-Command-Chat-1.0.10.apk" (case-insensitive prefix; .exe/.apk/.zip).
pub fn version_in_name(name: &str) -> Option<(u32, u32, u32)> {
    let lower = name.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".apk"))
        .or_else(|| lower.strip_suffix(".zip"))?;
    let rest = stem.strip_prefix("lan-command-chat-")?;
    let rest = rest.strip_prefix("setup-").unwrap_or(rest);
    parse_version(rest)
}

/// Read the GitHub JSON. Version = setup name, else program name, else apk name, else tag_name.
pub fn parse_release(json: &str) -> Option<Release> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let obj = value.as_object()?;

    let page = obj
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or(RELEASES_PAGE)
        .to_owned();
    let notes = obj
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();

    let mut setup: Option<Asset> = None;
    let mut program: Option<Asset> = None;
    let mut apk: Option<Asset> = None;

    if let Some(assets) = obj.get("assets").and_then(|v| v.as_array()) {
        for entry in assets {
            let name = match entry.get("name").and_then(|v| v.as_str()) {
                Some(n) => n,
                None => continue,
            };
            let url = entry
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let size = entry.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            let sha256 = entry
                .get("digest")
                .and_then(|v| v.as_str())
                .map(|d| d.to_ascii_lowercase())
                .and_then(|d| d.strip_prefix("sha256:").map(|s| s.to_owned()));
            let asset = Asset { name: name.to_owned(), url, size, sha256 };

            let lower = name.to_ascii_lowercase();
            if setup.is_none() && lower.contains("setup") && lower.ends_with(".exe") {
                setup = Some(asset);
            } else if program.is_none()
                && lower.ends_with(".exe")
                && !lower.contains("setup")
                && version_in_name(name).is_some()
            {
                program = Some(asset);
            } else if apk.is_none() && lower.ends_with(".apk") {
                apk = Some(asset);
            }
        }
    }

    let version = setup
        .as_ref()
        .and_then(|a| version_in_name(&a.name))
        .or_else(|| program.as_ref().and_then(|a| version_in_name(&a.name)))
        .or_else(|| apk.as_ref().and_then(|a| version_in_name(&a.name)))
        .or_else(|| {
            obj.get("tag_name")
                .and_then(|v| v.as_str())
                .and_then(parse_version)
        })?;

    Some(Release { version, page, notes, setup, program, apk })
}

/// Is `latest` newer than `current` (both "X.Y.Z")? Numeric comparison.
pub fn is_newer(latest: (u32, u32, u32), current: &str) -> bool {
    match parse_version(current) {
        Some(c) => latest > c,
        None => latest > (0, 0, 0),
    }
}

/// "1.0.10"
pub fn version_string(v: (u32, u32, u32)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(windows)]
pub fn fetch_latest() -> Result<Release, String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    let script = format!(
        "$ProgressPreference='SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; (Invoke-WebRequest -UseBasicParsing -Headers @{{'User-Agent'='LAN-Command-Chat'}} -Uri '{RELEASES_API}').Content"
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|_| "No internet connection or GitHub can't be reached.".to_owned())?;
    if !output.status.success() {
        return Err("No internet connection or GitHub can't be reached.".to_owned());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_release(text.trim())
        .ok_or_else(|| "GitHub's answer couldn't be read.".to_owned())
}

#[cfg(not(windows))]
pub fn fetch_latest() -> Result<Release, String> {
    Err("Updates are checked on Windows only.".to_owned())
}

#[cfg(windows)]
pub fn download(asset: &Asset, dest: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    let url = asset.url.replace('\'', "''");
    let target = dest.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ProgressPreference='SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing -Headers @{{'User-Agent'='LAN-Command-Chat'}} -Uri '{url}' -OutFile '{target}'"
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|_| "No internet connection or GitHub can't be reached.".to_owned())?;
    if !output.status.success() {
        let _ = std::fs::remove_file(dest);
        return Err("No internet connection or GitHub can't be reached.".to_owned());
    }

    let damaged = || {
        let _ = std::fs::remove_file(dest);
        "The download was damaged; try again.".to_owned()
    };

    match std::fs::metadata(dest) {
        Ok(m) if m.len() == asset.size => {}
        _ => return Err(damaged()),
    }
    if let Some(expected) = asset.sha256.as_deref() {
        match sha256_file(dest) {
            Ok(got) if got.eq_ignore_ascii_case(expected) => {}
            _ => return Err(damaged()),
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn download(_asset: &Asset, _dest: &std::path::Path) -> Result<(), String> {
    Err("Downloads are checked on Windows only.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_cases() {
        assert_eq!(parse_version("1.0.10"), Some((1, 0, 10)));
        assert_eq!(parse_version("v2.3.4"), Some((2, 3, 4)));
        assert_eq!(parse_version("1.0.10-beta"), Some((1, 0, 10)));
        assert_eq!(parse_version("Alpine"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("1.0"), None);
    }

    #[test]
    fn version_in_name_cases() {
        assert_eq!(version_in_name("LAN-Command-Chat-Setup-1.0.10.exe"), Some((1, 0, 10)));
        assert_eq!(version_in_name("LAN-Command-Chat-1.0.10.apk"), Some((1, 0, 10)));
        assert_eq!(version_in_name("lan-command-chat-setup-1.2.3.EXE"), Some((1, 2, 3)));
        assert_eq!(version_in_name("readme.txt"), None);
    }

    const SAMPLE: &str = r#"{"html_url":"https://github.com/Oneshotblu/LAN-Command-Chat/releases/tag/Alpine","tag_name":"Alpine","name":"First blood",
 "body":"notes…","assets":[
  {"name":"LAN-Command-Chat-1.0.10.apk","size":11486091,"digest":"sha256:046a3c56e7109bde3e0302e8ce3449c8c21344edf1c7bf9ec223e3c4d87198d7",
   "browser_download_url":"https://github.com/Oneshotblu/LAN-Command-Chat/releases/download/Alpine/LAN-Command-Chat-1.0.10.apk"},
  {"name":"LAN-Command-Chat-Setup-1.0.10.exe","size":24008192,"digest":"sha256:325332e3c98e8392107127d82361f3fb1cadabfa4163186b3ac0eaeebc5d0f7c",
   "browser_download_url":"https://github.com/Oneshotblu/LAN-Command-Chat/releases/download/Alpine/LAN-Command-Chat-Setup-1.0.10.exe"}]}"#;

    #[test]
    fn parse_release_sample() {
        let r = parse_release(SAMPLE).expect("sample release");
        assert_eq!(r.version, (1, 0, 10));
        assert_eq!(r.page, "https://github.com/Oneshotblu/LAN-Command-Chat/releases/tag/Alpine");
        assert_eq!(r.notes, "notes…");
        let setup = r.setup.expect("setup");
        assert_eq!(setup.name, "LAN-Command-Chat-Setup-1.0.10.exe");
        assert_eq!(setup.size, 24_008_192);
        assert_eq!(
            setup.url,
            "https://github.com/Oneshotblu/LAN-Command-Chat/releases/download/Alpine/LAN-Command-Chat-Setup-1.0.10.exe"
        );
        assert_eq!(setup.sha256.as_deref(), Some("325332e3c98e8392107127d82361f3fb1cadabfa4163186b3ac0eaeebc5d0f7c"));
        let apk = r.apk.expect("apk");
        assert_eq!(apk.name, "LAN-Command-Chat-1.0.10.apk");
        assert_eq!(apk.size, 11_486_091);
        assert_eq!(
            apk.url,
            "https://github.com/Oneshotblu/LAN-Command-Chat/releases/download/Alpine/LAN-Command-Chat-1.0.10.apk"
        );
        assert_eq!(apk.sha256.as_deref(), Some("046a3c56e7109bde3e0302e8ce3449c8c21344edf1c7bf9ec223e3c4d87198d7"));
    }

    #[test]
    fn parse_release_program_only() {
        // Like the real 1.3.0 release: the program .exe and the apk, no Setup.
        let json = r#"{"html_url":"https://github.com/Oneshotblu/LAN-Command-Chat/releases/tag/gregor","tag_name":"gregor","body":"notes",
 "assets":[
  {"name":"LAN-Command-Chat-1.3.0.exe","size":25000000,"digest":"sha256:aaaa3c56e7109bde3e0302e8ce3449c8c21344edf1c7bf9ec223e3c4d87198d7",
   "browser_download_url":"https://github.com/Oneshotblu/LAN-Command-Chat/releases/download/gregor/LAN-Command-Chat-1.3.0.exe"},
  {"name":"LAN-Command-Chat-1.3.0.apk","size":11486091,"digest":"sha256:046a3c56e7109bde3e0302e8ce3449c8c21344edf1c7bf9ec223e3c4d87198d7",
   "browser_download_url":"https://github.com/Oneshotblu/LAN-Command-Chat/releases/download/gregor/LAN-Command-Chat-1.3.0.apk"}]}"#;
        let r = parse_release(json).expect("program-only release");
        assert_eq!(r.version, (1, 3, 0));
        assert_eq!(r.setup, None);
        let program = r.program.expect("program");
        assert_eq!(program.name, "LAN-Command-Chat-1.3.0.exe");
        assert_eq!(program.size, 25_000_000);
        assert_eq!(
            program.url,
            "https://github.com/Oneshotblu/LAN-Command-Chat/releases/download/gregor/LAN-Command-Chat-1.3.0.exe"
        );
        assert_eq!(program.sha256.as_deref(), Some("aaaa3c56e7109bde3e0302e8ce3449c8c21344edf1c7bf9ec223e3c4d87198d7"));
        assert_eq!(r.apk.expect("apk").name, "LAN-Command-Chat-1.3.0.apk");
    }

    #[test]
    fn parse_release_prefers_setup() {
        let json = r#"{"tag_name":"gregor","assets":[
  {"name":"LAN-Command-Chat-1.3.0.exe","size":2,"digest":null,"browser_download_url":"u1"},
  {"name":"LAN-Command-Chat-Setup-1.3.0.exe","size":3,"digest":null,"browser_download_url":"u2"}]}"#;
        let r = parse_release(json).expect("both-asset release");
        assert_eq!(r.version, (1, 3, 0));
        assert_eq!(r.setup.expect("setup").name, "LAN-Command-Chat-Setup-1.3.0.exe");
        assert_eq!(r.program.expect("program").name, "LAN-Command-Chat-1.3.0.exe");
    }

    #[test]
    fn parse_release_edge_cases() {
        let null_digest = r#"{"tag_name":"Alpine","assets":[{"name":"LAN-Command-Chat-1.0.11.apk","size":1,"digest":null,"browser_download_url":"u"}]}"#;
        let r = parse_release(null_digest).expect("null digest release");
        assert_eq!(r.version, (1, 0, 11));
        assert_eq!(r.apk.expect("apk").sha256, None);

        let tagged = r#"{"tag_name":"v1.2.3","assets":[]}"#;
        let r = parse_release(tagged).expect("tag release");
        assert_eq!(r.version, (1, 2, 3));

        assert_eq!(parse_release("{}"), None);
        assert_eq!(parse_release("not json"), None);
    }

    #[test]
    fn is_newer_cases() {
        assert!(is_newer((1, 0, 10), "1.0.9"));
        assert!(!is_newer((1, 0, 10), "1.0.10"));
        assert!(!is_newer((1, 0, 9), "1.0.10"));
        assert!(is_newer((2, 0, 0), "1.9.99"));
        assert!(is_newer((1, 0, 0), "garbage"));
        assert!(!is_newer((0, 0, 0), "garbage"));
    }

    #[test]
    fn sha256_file_abc() {
        let path = std::env::temp_dir().join(format!(
            "lancc_sha256_{}_{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, b"abc").expect("write temp file");
        let got = sha256_file(&path).expect("hash temp file");
        let _ = std::fs::remove_file(&path);
        assert_eq!(got, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    #[ignore]
    fn real_fetch_latest() {
        match fetch_latest() {
            Ok(r) => println!(
                "latest = {}, page = {}, setup = {:?}, program = {:?}, apk = {:?}",
                version_string(r.version), r.page, r.setup, r.program, r.apk
            ),
            Err(e) => println!("fetch_latest error: {e}"),
        }
    }
}
