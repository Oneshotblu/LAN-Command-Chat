//! Downloading the Android app from the PC over the messaging port (HTTP with a token),
//! while normal encrypted messaging keeps working on the same port.

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lancc::apkshare;
use lancc::protocol::{MsgKind, WireMessage};
use lancc::transport::{NodeEvent, SendTarget};

use common::{drain, start_node, temp_dir, wait_for};

/// The share state is one per process: run the tests in this file one at a time.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn request(addr: SocketAddr, raw: &[u8]) -> (String, String, Vec<u8>) {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(raw).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let pos = out.windows(4).position(|w| w == b"\r\n\r\n").expect("HTTP head");
    let head = String::from_utf8(out[..pos].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().to_string();
    let headers = lines.collect::<Vec<_>>().join("\r\n");
    let body = out[pos + 4..].to_vec();
    (status, headers, body)
}

fn get(addr: SocketAddr, path: &str) -> (String, String, Vec<u8>) {
    request(addr, format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes())
}

fn make_apk(tag: &str, len: usize) -> (std::path::PathBuf, Vec<u8>) {
    let dir = temp_dir(tag);
    let path = dir.join(apkshare::LOCAL_APK_NAME);
    let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
    std::fs::write(&path, &data).unwrap();
    (path, data)
}

#[test]
fn valid_token_downloads_the_whole_apk_with_http_headers() {
    let _guard = lock();
    let (path, data) = make_apk("apk-ok", 200_000);
    let b = start_node("Bob");
    let token = apkshare::begin(Some(path), Duration::from_secs(600));
    assert_eq!(token.len(), 32);
    assert!(token.bytes().all(|c| c.is_ascii_hexdigit()));
    let name = apkshare::apk_name();
    assert_eq!(name, format!("LAN-Command-Chat-{}.apk", lancc::VERSION));
    let path = format!("/apk/{token}/{name}");
    let url = apkshare::url("127.0.0.1", b.addr.port(), &token);
    assert!(url.ends_with(&path), "QR address {url}");

    let (status, headers, body) = get(b.addr, &path);
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(headers.contains("Content-Type: application/vnd.android.package-archive"), "{headers}");
    assert!(headers.contains(&format!("Content-Length: {}", data.len())), "{headers}");
    assert!(
        headers.contains(&format!("Content-Disposition: attachment; filename=\"{name}\"")),
        "{headers}"
    );
    assert_eq!(body, data, "download is byte for byte identical");
    assert_eq!(apkshare::downloads(), 1, "the counter goes up once");

    // Odd paths are not served (only GET on the expected file is; methods/paths are in the unit tests).
    let (status, _, _) = get(b.addr, &format!("/apk/{token}/../config"));
    assert_eq!(status, "HTTP/1.1 404 Not Found");
    let (status, _, _) = get(b.addr, &format!("/apk/{token}/other.apk"));
    assert_eq!(status, "HTTP/1.1 404 Not Found");
    assert_eq!(apkshare::downloads(), 1);

    // Wrong token, closed dialog and expired link are all 404.
    let (status, _, _) = get(b.addr, &format!("/apk/{}/{}", apkshare::new_token(), name));
    assert_eq!(status, "HTTP/1.1 404 Not Found");
    assert_eq!(apkshare::downloads(), 1);
    apkshare::close();
    let (status, _, _) = get(b.addr, &path);
    assert_eq!(status, "HTTP/1.1 404 Not Found");

    apkshare::begin(Some(common::temp_dir("apk-expired").join("not-there.apk")), Duration::ZERO);
    let (status, _, _) = get(b.addr, &path);
    assert_eq!(status, "HTTP/1.1 404 Not Found");
    apkshare::close();
}

#[test]
fn normal_encrypted_messaging_still_works_on_the_same_port() {
    let _guard = lock();
    let (path, _data) = make_apk("apk-msg", 10_000);
    let a = start_node("Alice");
    let b = start_node("Bob");
    let token = apkshare::begin(Some(path), Duration::from_secs(600));
    let url_path = format!("/apk/{token}/{}", apkshare::apk_name());
    let (status, _, body) = get(b.addr, &url_path);
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert_eq!(body.len(), 10_000);

    let msg = WireMessage {
        msg_id: "apk-m1".into(),
        kind: MsgKind::Text,
        text: "hello after the HTTP download".into(),
        sent_at: lancc::now_ms(),
        image_mime: None,
        image_w: 0,
        image_h: 0,
        body_len: 0,
        reply_to: None,
        group_id: None,
        file_name: None,
        edit_of: None,
    };
    a.node.send(SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr }, msg, Arc::new(Vec::new()));
    let got = wait_for(&b.rx, 10, |e| match e {
        NodeEvent::Incoming { from, msg, .. } => Some((from.device_id.clone(), msg.text.clone())),
        _ => None,
    });
    assert_eq!(got, (a.identity.device_id.clone(), "hello after the HTTP download".into()));
    let result = wait_for(&a.rx, 10, |e| match e {
        NodeEvent::SendDone { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
    let _ = drain(&b.rx, 100);
    apkshare::close();
}
