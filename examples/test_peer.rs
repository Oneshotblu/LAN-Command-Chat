//! A headless "test PC" for trying the phone app (or another PC) without a second computer.
//!
//!   cargo run --example test_peer -- [--bind 127.0.0.1] [--seconds 120] [--reply-to IP:PORT]
//!
//! It announces itself, answers discovery queries, prints every message it receives and
//! answers with a command block and a screenshot. With the Android emulator: in the app use
//! "Add a PC by address" -> 10.0.2.2, and run `adb forward tcp:47900 tcp:47821` plus
//! `--reply-to 127.0.0.1:47900` so the answers can reach the emulator.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;
use lancc::crypto::{Identity, to_hex};
use lancc::discovery::{Discovery, DiscoveryConfig, DiscoveryEvent};
use lancc::protocol::{Announce, AnnounceKind, HandshakeHello, MsgKind, WireMessage};
use lancc::transport::{Node, NodeEvent, SendTarget};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let bind: IpAddr = arg("--bind").and_then(|s| s.parse().ok()).unwrap_or([127, 0, 0, 1].into());
    let seconds: u64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(120);
    let reply_to: Option<SocketAddr> = arg("--reply-to").and_then(|s| s.parse().ok());

    let id = Identity::generate();
    let port = lancc::DEFAULT_MESSAGE_PORT;
    let hello = Arc::new(Mutex::new(HandshakeHello {
        device_id: id.device_id.clone(),
        name: "Test PC".into(),
        host: "TEST-PC".into(),
        port,
        os: lancc::protocol::this_os(),
    }));
    let waker: lancc::discovery::Waker = Arc::new(|| {});
    let (ntx, nrx) = unbounded();
    let node = Node::start(SocketAddr::new(bind, port), id.clone(), hello, Default::default(), ntx, waker.clone());
    let (dtx, drx) = unbounded();
    let me = Announce::new(AnnounceKind::Hello, &id.device_id, "Test PC", "TEST-PC", port, &to_hex(&id.public));
    let cfg = DiscoveryConfig {
        bind: SocketAddr::new(bind, lancc::DISCOVERY_PORT),
        use_broadcast: !bind.is_loopback(),
        targets: vec![],
        interval: Duration::from_secs(3),
    };
    let _disc = Discovery::start(cfg, me, dtx, waker).expect("discovery port");
    println!("test peer ready on {bind} (messages {port}, discovery {})", lancc::DISCOVERY_PORT);

    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        for ev in drx.try_iter() {
            if let DiscoveryEvent::Seen { announce, ip } = ev {
                println!("SEEN {} ({}) at {ip}:{}", announce.name, announce.host, announce.port);
            }
        }
        if let Ok(ev) = nrx.recv_timeout(Duration::from_millis(200)) {
            match ev {
                NodeEvent::Listening { port } => println!("LISTENING {port}"),
                NodeEvent::Incoming { from, msg, body, .. } => {
                    println!("RECEIVED from {}: {:?} ({} bytes attached)", from.name, msg.text, body.len());
                    if let Some(addr) = reply_to {
                        let target = SendTarget { device_id: from.device_id.clone(), addr };
                        let text = WireMessage {
                            msg_id: uuid::Uuid::new_v4().simple().to_string(),
                            kind: MsgKind::Text,
                            text: format!("Got it: **{}**. Try this:\n```powershell\nGet-NetIPConfiguration | Select InterfaceAlias, IPv4Address\n```", msg.text.lines().next().unwrap_or("")),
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
                        node.send(target.clone(), text, Arc::new(Vec::new()));
                        let shot = lancc::imaging::prepare(&lancc::imaging::sample_screenshot(1280, 720, 5)).unwrap();
                        let img = WireMessage {
                            msg_id: uuid::Uuid::new_v4().simple().to_string(),
                            kind: MsgKind::Image,
                            text: "Screenshot from the test PC".into(),
                            sent_at: lancc::now_ms(),
                            image_mime: Some(shot.mime.into()),
                            image_w: shot.width,
                            image_h: shot.height,
                            body_len: shot.bytes.len() as u64,
                            reply_to: None,
                            group_id: None,
                            file_name: None,
                            edit_of: None,
                        };
                        node.send(target, img, Arc::new(shot.bytes));
                    }
                }
                NodeEvent::SendDone { msg_id, result, .. } => println!("SENT {msg_id}: {result:?}"),
                NodeEvent::NewPeerPinned { hello, .. } => println!("PINNED {}", hello.name),
                other => {
                    let _ = other;
                }
            }
        }
    }
    println!("test peer finished");
}
