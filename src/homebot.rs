//! The local "home bot": typed commands for the smart home, answered by Home Assistant.
//!
//! Alexa and Google Home have no local way to receive typed commands (only through
//! Amazon's / Google's servers), so the bot talks to **Home Assistant** on the local
//! network instead. It controls the same lights, plugs, thermostats… (and the devices
//! you use with Alexa or Google Home can be added to it). Requests go to Home
//! Assistant's conversation API (`POST /api/conversation/process`) with a long-lived
//! access token, over plain HTTP on the LAN. Addresses outside the local network are
//! refused, so nothing leaves the network.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde::Deserialize;

/// Where Home Assistant is and how to talk to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HomeBotConfig {
    /// e.g. `http://homeassistant.local:8123` or `192.168.1.10`
    pub url: String,
    /// A Home Assistant long-lived access token (Profile › Security).
    pub token: String,
    /// Language for Assist (e.g. `it`, `en`); empty = Home Assistant's own language.
    pub language: String,
}

/// What kind of answer Home Assistant gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyKind {
    /// It did something ("Turned on the light").
    Done,
    /// It answered a question ("The temperature is 21 °C").
    Answer,
    /// It didn't understand or couldn't do it.
    Error,
}

/// Home Assistant's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotReply {
    pub kind: ReplyKind,
    pub speech: String,
    /// Keep passing this back so follow-up questions have context.
    pub conversation_id: Option<String>,
}

/// Why the bot couldn't answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotError {
    NotConfigured,
    BadAddress(String),
    HttpsNotSupported,
    NotLocal(String),
    Unreachable(String),
    Unauthorized,
    Http(u16),
    BadResponse(String),
}

impl BotError {
    /// Plain-language explanation.
    pub fn friendly(&self) -> String {
        match self {
            BotError::NotConfigured => "The home bot isn't set up yet. Open Settings › Home bot and enter your Home Assistant address and access token.".into(),
            BotError::BadAddress(a) => format!("\"{a}\" doesn't look like a Home Assistant address. Use something like http://192.168.1.10:8123."),
            BotError::HttpsNotSupported => "Use Home Assistant's local address starting with http:// (for example http://homeassistant.local:8123), not an https:// internet address.".into(),
            BotError::NotLocal(a) => format!("{a} isn't on your local network. The home bot only talks to Home Assistant inside your network."),
            BotError::Unreachable(e) => format!("Couldn't reach Home Assistant ({e}). Check that it's on and that the address in Settings is right."),
            BotError::Unauthorized => "Home Assistant refused the access token. Create a new long-lived token (Profile › Security) and paste it in Settings.".into(),
            BotError::Http(code) => format!("Home Assistant answered with an error (HTTP {code})."),
            BotError::BadResponse(e) => format!("Home Assistant's answer couldn't be read ({e})."),
        }
    }
}

/// Parsed address: host, port and path prefix (for reverse proxies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub base_path: String,
}

/// Accepts `http://host:port/path`, `host:port` or `host` (default port 8123).
pub fn parse_url(url: &str) -> Result<Target, BotError> {
    let u = url.trim().trim_end_matches('/');
    if u.is_empty() {
        return Err(BotError::NotConfigured);
    }
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Err(BotError::HttpsNotSupported);
    }
    let rest = if lower.starts_with("http://") { &u[7..] } else { u };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, String::new()),
    };
    let (host, port) = if let Some(stripped) = hostport.strip_prefix('[') {
        // [ipv6]:port
        let end = stripped.find(']').ok_or_else(|| BotError::BadAddress(url.into()))?;
        let host = &stripped[..end];
        let port = stripped[end + 1..].strip_prefix(':').map(|p| p.parse::<u16>()).transpose().map_err(|_| BotError::BadAddress(url.into()))?;
        (host.to_string(), port.unwrap_or(8123))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| BotError::BadAddress(url.into()))?),
            None => (hostport.to_string(), 8123),
        }
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err(BotError::BadAddress(url.into()));
    }
    Ok(Target { host, port, base_path: path })
}

/// Is this address inside a local network (private, link-local or this computer)?
pub fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn connect(t: &Target) -> Result<TcpStream, BotError> {
    let addrs: Vec<SocketAddr> = (t.host.as_str(), t.port)
        .to_socket_addrs()
        .map_err(|e| BotError::Unreachable(format!("can't find {}: {e}", t.host)))?
        .collect();
    let local: Vec<SocketAddr> = addrs.iter().copied().filter(|a| is_local_ip(a.ip())).collect();
    if local.is_empty() {
        return Err(match addrs.first() {
            Some(a) => BotError::NotLocal(a.ip().to_string()),
            None => BotError::Unreachable(format!("can't find {}", t.host)),
        });
    }
    let mut last = String::new();
    for a in local {
        match TcpStream::connect_timeout(&a, Duration::from_secs(4)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(30))).ok();
                s.set_write_timeout(Some(Duration::from_secs(10))).ok();
                return Ok(s);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(BotError::Unreachable(last))
}

/// A minimal HTTP/1.1 request (plain HTTP on the LAN). Returns status and body.
fn request(cfg: &HomeBotConfig, method: &str, path: &str, body: Option<&[u8]>) -> Result<(u16, Vec<u8>), BotError> {
    let t = parse_url(&cfg.url)?;
    if cfg.token.trim().is_empty() {
        return Err(BotError::NotConfigured);
    }
    let mut stream = connect(&t)?;
    let host_header = if t.host.contains(':') { format!("[{}]:{}", t.host, t.port) } else { format!("{}:{}", t.host, t.port) };
    let mut req = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {host_header}\r\nAuthorization: Bearer {}\r\nAccept: application/json\r\nUser-Agent: LAN-Command-Chat\r\nConnection: close\r\n",
        t.base_path,
        cfg.token.trim()
    );
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    let mut out = req.into_bytes();
    if let Some(b) = body {
        out.extend_from_slice(b);
    }
    stream.write_all(&out).map_err(|e| BotError::Unreachable(e.to_string()))?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| BotError::Unreachable(e.to_string()))?;
    parse_response(&raw)
}

/// Split an HTTP/1.1 response into status and (de-chunked) body.
pub fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>), BotError> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| BotError::BadResponse("incomplete answer".into()))?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut body = raw[split + 4..].to_vec();
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| BotError::BadResponse("no status".into()))?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    if chunked {
        body = dechunk(&body).ok_or_else(|| BotError::BadResponse("broken chunked body".into()))?;
    }
    Ok((status, body))
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = b.windows(2).position(|w| w == b"\r\n")?;
        let size_txt = String::from_utf8_lossy(&b[..line_end]);
        let size = usize::from_str_radix(size_txt.split(';').next()?.trim(), 16).ok()?;
        b = &b[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if b.len() < size {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = b.get(size + 2..)?;
    }
}

#[derive(Deserialize)]
struct ApiProcess {
    response: ApiResponse,
    #[serde(default)]
    conversation_id: Option<String>,
}

#[derive(Deserialize)]
struct ApiResponse {
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    speech: Option<ApiSpeech>,
    #[serde(default)]
    data: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ApiSpeech {
    #[serde(default)]
    plain: Option<ApiPlain>,
}

#[derive(Deserialize)]
struct ApiPlain {
    #[serde(default)]
    speech: String,
}

/// Turn Home Assistant's JSON answer into a [`BotReply`].
pub fn parse_reply(body: &[u8]) -> Result<BotReply, BotError> {
    let p: ApiProcess = serde_json::from_slice(body).map_err(|e| BotError::BadResponse(e.to_string()))?;
    let kind = match p.response.response_type.as_str() {
        "action_done" => ReplyKind::Done,
        "query_answer" => ReplyKind::Answer,
        _ => ReplyKind::Error,
    };
    let mut speech = p.response.speech.and_then(|s| s.plain).map(|p| p.speech).unwrap_or_default();
    // Mention devices that failed, if any.
    if let Some(failed) = p.response.data.as_ref().and_then(|d| d.get("failed")).and_then(|f| f.as_array())
        && !failed.is_empty()
    {
        let names: Vec<String> =
            failed.iter().filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(String::from)).collect();
        if !names.is_empty() {
            speech.push_str(&format!("\nNot done: {}", names.join(", ")));
        }
    }
    if speech.trim().is_empty() {
        speech = match kind {
            ReplyKind::Done => "Done.".into(),
            ReplyKind::Answer => "(no answer)".into(),
            ReplyKind::Error => "Home Assistant didn't understand that.".into(),
        };
    }
    Ok(BotReply { kind, speech, conversation_id: p.conversation_id })
}

/// Send a typed command / question to Home Assistant's Assist.
pub fn ask(cfg: &HomeBotConfig, text: &str, conversation_id: Option<&str>) -> Result<BotReply, BotError> {
    let mut body = serde_json::json!({ "text": text });
    if !cfg.language.trim().is_empty() {
        body["language"] = serde_json::Value::String(cfg.language.trim().to_string());
    }
    if let Some(c) = conversation_id {
        body["conversation_id"] = serde_json::Value::String(c.to_string());
    }
    let (status, resp) = request(cfg, "POST", "/api/conversation/process", Some(body.to_string().as_bytes()))?;
    match status {
        200 => parse_reply(&resp),
        401 | 403 => Err(BotError::Unauthorized),
        code => Err(BotError::Http(code)),
    }
}

/// Check the address and token ("Test connection" in Settings).
pub fn check(cfg: &HomeBotConfig) -> Result<String, BotError> {
    let (status, body) = request(cfg, "GET", "/api/", None)?;
    match status {
        200 => {
            let msg = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(String::from))
                .unwrap_or_else(|| "OK".into());
            Ok(format!("Connected to Home Assistant: {msg}"))
        }
        401 | 403 => Err(BotError::Unauthorized),
        code => Err(BotError::Http(code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_understood() {
        assert_eq!(parse_url("http://homeassistant.local:8123").unwrap(), Target { host: "homeassistant.local".into(), port: 8123, base_path: String::new() });
        assert_eq!(parse_url("192.168.1.10").unwrap().port, 8123);
        assert_eq!(parse_url("192.168.1.10:9000/").unwrap().port, 9000);
        assert_eq!(parse_url("http://10.0.0.5:8123/ha").unwrap().base_path, "/ha");
        assert_eq!(parse_url("http://[fd00::5]:8123").unwrap().host, "fd00::5");
        assert_eq!(parse_url("https://my.cloud.example"), Err(BotError::HttpsNotSupported));
        assert_eq!(parse_url(""), Err(BotError::NotConfigured));
        assert!(matches!(parse_url("http://host:port"), Err(BotError::BadAddress(_))));
    }

    #[test]
    fn only_local_addresses() {
        assert!(is_local_ip("192.168.1.10".parse().unwrap()));
        assert!(is_local_ip("10.1.2.3".parse().unwrap()));
        assert!(is_local_ip("127.0.0.1".parse().unwrap()));
        assert!(is_local_ip("fd12::1".parse().unwrap()));
        assert!(!is_local_ip("8.8.8.8".parse().unwrap()));
        assert!(!is_local_ip("2001:4860::8888".parse().unwrap()));
    }

    #[test]
    fn answers_are_read() {
        let body = br#"{"response":{"response_type":"action_done","language":"it","speech":{"plain":{"speech":"Luce accesa","extra_data":null}},"data":{"targets":[],"success":[{"name":"Soggiorno"}],"failed":[]}},"conversation_id":"abc"}"#;
        let r = parse_reply(body).unwrap();
        assert_eq!(r.kind, ReplyKind::Done);
        assert_eq!(r.speech, "Luce accesa");
        assert_eq!(r.conversation_id.as_deref(), Some("abc"));
        let err = br#"{"response":{"response_type":"error","speech":{"plain":{"speech":"Sorry, I couldn't understand that"}},"data":{"code":"no_intent_match"}}}"#;
        assert_eq!(parse_reply(err).unwrap().kind, ReplyKind::Error);
        let failed = br#"{"response":{"response_type":"action_done","speech":{"plain":{"speech":"Done"}},"data":{"failed":[{"name":"Garage"}]}}}"#;
        assert!(parse_reply(failed).unwrap().speech.contains("Not done: Garage"));
    }

    #[test]
    fn http_responses_are_parsed() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(parse_response(plain).unwrap(), (200, b"{}".to_vec()));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked).unwrap(), (200, b"{\"a\":1}".to_vec()));
        assert_eq!(parse_response(b"HTTP/1.1 401 Unauthorized\r\n\r\n").unwrap().0, 401);
    }
}
