//! The local home bot against a stand-in Home Assistant on 127.0.0.1: the typed command
//! is sent with the token, the answer comes back, bad tokens and missing servers are
//! explained, and addresses outside the local network are refused.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use lancc::homebot::{BotError, HomeBotConfig, ReplyKind, ask, check};

/// Serve one HTTP request; hand back the raw request text.
fn fake_home_assistant(status: &'static str, body: &'static str) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        // Read headers, then the body announced by Content-Length.
        loop {
            let n = s.read(&mut chunk).unwrap();
            buf.extend_from_slice(&chunk[..n]);
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                if buf.len() >= end + 4 + len {
                    break;
                }
            }
            if n == 0 {
                break;
            }
        }
        tx.send(String::from_utf8_lossy(&buf).to_string()).unwrap();
        let resp = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        s.write_all(resp.as_bytes()).unwrap();
    });
    (format!("http://{addr}"), rx)
}

#[test]
fn a_typed_command_reaches_home_assistant_and_the_answer_comes_back() {
    let (url, rx) = fake_home_assistant(
        "200 OK",
        r#"{"response":{"response_type":"action_done","language":"it","speech":{"plain":{"speech":"Ho acceso la luce del soggiorno"}},"data":{"success":[{"name":"Soggiorno"}],"failed":[]}},"conversation_id":"c-1"}"#,
    );
    let cfg = HomeBotConfig { url, token: "secret-token".into(), language: "it".into() };
    let reply = ask(&cfg, "accendi la luce del soggiorno", Some("c-0")).unwrap();
    assert_eq!(reply.kind, ReplyKind::Done);
    assert_eq!(reply.speech, "Ho acceso la luce del soggiorno");
    assert_eq!(reply.conversation_id.as_deref(), Some("c-1"));

    let req = rx.recv().unwrap();
    assert!(req.starts_with("POST /api/conversation/process HTTP/1.1"));
    assert!(req.contains("Authorization: Bearer secret-token"));
    assert!(req.contains(r#""text":"accendi la luce del soggiorno""#));
    assert!(req.contains(r#""language":"it""#));
    assert!(req.contains(r#""conversation_id":"c-0""#));
}

#[test]
fn test_connection_and_bad_token() {
    let (url, _rx) = fake_home_assistant("200 OK", r#"{"message":"API running."}"#);
    let ok = check(&HomeBotConfig { url, token: "t".into(), language: String::new() }).unwrap();
    assert!(ok.contains("API running."));

    let (url, _rx) = fake_home_assistant("401 Unauthorized", "");
    let err = ask(&HomeBotConfig { url, token: "wrong".into(), language: String::new() }, "hi", None).unwrap_err();
    assert_eq!(err, BotError::Unauthorized);
    assert!(err.friendly().contains("token"));
}

#[test]
fn missing_setup_unreachable_server_and_internet_addresses_are_explained() {
    let none = HomeBotConfig::default();
    assert_eq!(ask(&none, "hi", None).unwrap_err(), BotError::NotConfigured);

    // Nothing listening on that port.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let cfg = HomeBotConfig { url: format!("http://127.0.0.1:{port}"), token: "t".into(), language: String::new() };
    assert!(matches!(ask(&cfg, "hi", None).unwrap_err(), BotError::Unreachable(_)));

    // Public internet addresses are never contacted.
    let public = HomeBotConfig { url: "http://8.8.8.8:8123".into(), token: "t".into(), language: String::new() };
    assert_eq!(ask(&public, "hi", None).unwrap_err(), BotError::NotLocal("8.8.8.8".into()));
    let cloud = HomeBotConfig { url: "https://example.ui.nabu.casa".into(), token: "t".into(), language: String::new() };
    assert_eq!(ask(&cloud, "hi", None).unwrap_err(), BotError::HttpsNotSupported);
}
