//! Sharing the Android app with a phone on the same Wi-Fi: a small HTTP server on
//! the messaging port, reachable only while the QR code dialog is open.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long a QR link works after the dialog is opened.
pub const SHARE_TTL: Duration = Duration::from_secs(600);
/// The APK file installed next to the program.
pub const LOCAL_APK_NAME: &str = "LAN-Command-Chat.apk";
/// Largest request (line + headers) read before giving up.
pub const MAX_REQUEST: usize = 8 * 1024;
/// Longest request line accepted.
pub const MAX_LINE: usize = 2048;

/// What the open dialog is sharing right now.
pub struct Active {
    pub token: String,
    pub expires: Instant,
    pub path: Option<PathBuf>,
    pub downloads: u64,
}

static STATE: OnceLock<Mutex<Option<Active>>> = OnceLock::new();

fn state() -> &'static Mutex<Option<Active>> {
    STATE.get_or_init(|| Mutex::new(None))
}

/// 128 random bits as 32 lowercase hex characters (same random source as the TOTP secret).
pub fn new_token() -> String {
    let mut bytes = Vec::with_capacity(32);
    for _ in 0..2 {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    bytes.truncate(16);
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Start sharing `path` for `ttl`; returns the new token.
pub fn begin(path: Option<PathBuf>, ttl: Duration) -> String {
    let token = new_token();
    *state().lock().unwrap() = Some(Active {
        token: token.clone(),
        expires: Instant::now() + ttl,
        path,
        downloads: 0,
    });
    token
}

/// Stop sharing (the dialog closed).
pub fn close() {
    *state().lock().unwrap() = None;
}

/// Serve another local APK file.
pub fn set_path(path: PathBuf) {
    if let Some(a) = state().lock().unwrap().as_mut() {
        a.path = Some(path);
    }
}

/// How many times the APK was downloaded in the current share.
pub fn downloads() -> u64 {
    state().lock().unwrap().as_ref().map(|a| a.downloads).unwrap_or(0)
}

/// Is there no active share or has it expired?
pub fn expired() -> bool {
    state().lock().unwrap().as_ref().is_none_or(|a| Instant::now() >= a.expires)
}

/// Download file name (also the name sent in the HTTP headers).
pub fn apk_name() -> String {
    format!("LAN-Command-Chat-{}.apk", crate::VERSION)
}

/// The address encoded in the QR code.
pub fn url(ip: &str, port: u16, token: &str) -> String {
    format!("http://{ip}:{port}/apk/{token}/{}", apk_name())
}

/// Does this incoming connection start with an HTTP GET?
pub fn looks_like_http(stream: &TcpStream) -> bool {
    let mut buf = [0u8; 4];
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match stream.peek(&mut buf) {
            Ok(0) => return false,
            Ok(n) if n >= 4 => return &buf == b"GET ",
            Ok(n) => {
                if !b"GET ".starts_with(&buf[..n]) {
                    return false;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

/// Accepts only `GET /apk/<token>/<expected file name> HTTP/1.x`.
pub fn parse_request_line(line: &str) -> Option<(String, String)> {
    if line.len() > MAX_LINE {
        return None;
    }
    let mut parts = line.split(' ');
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if method != "GET" || !(version == "HTTP/1.1" || version == "HTTP/1.0") {
        return None;
    }
    let rest = target.strip_prefix("/apk/")?;
    let (token, file) = rest.split_once('/')?;
    if file.contains('/') || file.contains('\\') || file.contains("..") || file != apk_name() {
        return None;
    }
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    Some((token.to_string(), file.to_string()))
}

/// Same bytes, always checking the whole token.
fn token_matches(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn respond(stream: &mut TcpStream, head: &str) -> io::Result<()> {
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

fn not_found(stream: &mut TcpStream) -> io::Result<()> {
    respond(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

/// Read the request line and headers (at most [`MAX_REQUEST`] bytes).
fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        if buf.len() > MAX_REQUEST {
            return None;
        }
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            buf.truncate(pos);
            return String::from_utf8(buf).ok();
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

/// Serve one HTTP request on the messaging port. Never reveals other paths or files.
pub fn serve(stream: &mut TcpStream) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Some(head) = read_head(stream) else {
        return not_found(stream);
    };
    let first = head.split("\r\n").next().unwrap_or("");
    let Some((token, _file)) = parse_request_line(first) else {
        return not_found(stream);
    };
    let (path, len) = {
        let guard = state().lock().unwrap();
        let Some(active) = guard.as_ref() else {
            return not_found(stream);
        };
        if Instant::now() >= active.expires || !token_matches(&active.token, &token) {
            return not_found(stream);
        }
        let Some(path) = active.path.clone() else {
            return not_found(stream);
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            return not_found(stream);
        };
        if !meta.is_file() {
            return not_found(stream);
        }
        (path, meta.len())
    };
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(_) => return not_found(stream),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.android.package-archive\r\nContent-Length: {len}\r\nContent-Disposition: attachment; filename=\"{}\"\r\nConnection: close\r\n\r\n",
        apk_name()
    );
    if respond(stream, &head).is_err() {
        return Ok(());
    }
    let mut left = len;
    let mut buf = vec![0u8; 64 * 1024];
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = match file.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if stream.write_all(&buf[..n]).is_err() {
            return Ok(());
        }
        left -= n as u64;
    }
    let _ = stream.flush();
    if left == 0
        && let Some(active) = state().lock().unwrap().as_mut()
        && token_matches(&active.token, &token)
    {
        active.downloads += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_line(tok: &str) -> String {
        format!("GET /apk/{tok}/{} HTTP/1.1", apk_name())
    }

    #[test]
    fn accepts_only_the_expected_apk_path() {
        let tok = new_token();
        assert_eq!(tok.len(), 32);
        assert!(tok.bytes().all(|b| b.is_ascii_hexdigit()));
        let line = valid_line(&tok);
        assert_eq!(parse_request_line(&line), Some((tok.clone(), apk_name())));
        assert!(parse_request_line(&format!("GET /apk/{tok}/{} HTTP/1.0", apk_name())).is_some());
    }

    #[test]
    fn rejects_odd_paths_and_methods() {
        let tok = new_token();
        let name = apk_name();
        let bad = [
            format!("HEAD /apk/{tok}/{name} HTTP/1.1"),
            format!("POST /apk/{tok}/{name} HTTP/1.1"),
            format!("get /apk/{tok}/{name} HTTP/1.1"),
            format!("GET /apk/{tok}/{name}?x=1 HTTP/1.1"),
            format!("GET /apk/{tok}/{name}#f HTTP/1.1"),
            format!("GET /apk/{tok}/../{name} HTTP/1.1"),
            format!("GET /apk/{tok}/../../etc/passwd HTTP/1.1"),
            format!("GET /apk/../{name} HTTP/1.1"),
            format!("GET /apk/{tok}/%2e%2e/{name} HTTP/1.1"),
            format!("GET /apk/{tok}/{name}/ HTTP/1.1"),
            format!("GET /apk//{name} HTTP/1.1"),
            format!("GET /apk/{tok} HTTP/1.1"),
            format!("GET /apk/{tok}/{name} HTTP/2.0"),
            format!("GET /apk/{}/{name} HTTP/1.1", "z".repeat(32)),
            format!("GET /apk/{tok}/other.apk HTTP/1.1"),
            format!("GET /{tok}/{name} HTTP/1.1"),
            format!("GET /apk/{tok}/{name} HTTP/1.1 extra"),
            format!("GET /apk/{tok}/{name} \r\n HTTP/1.1"),
            format!("GET /apk/{tok}/{} HTTP/1.1", "x".repeat(MAX_LINE)),
            "GET ".to_string(),
            String::new(),
        ];
        for line in &bad {
            assert_eq!(parse_request_line(line), None, "must reject: {line:?}");
        }
    }

    #[test]
    fn token_comparison_is_exact() {
        let a = new_token();
        let mut b = a.clone();
        assert!(token_matches(&a, &b));
        let last = b.pop().unwrap();
        b.push(if last == '0' { '1' } else { '0' });
        assert!(!token_matches(&a, &b));
        assert!(!token_matches(&a, &a[..31]));
    }
}
