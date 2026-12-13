//! LAN discovery: two instances find each other, see name changes, answer queries
//! and notice when the other says goodbye.

mod common;

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use lancc::discovery::{Discovery, DiscoveryConfig, DiscoveryEvent};
use lancc::protocol::{Announce, AnnounceKind};

use common::{LOCAL, noop_waker};

fn free_udp_port() -> u16 {
    UdpSocket::bind((LOCAL, 0)).unwrap().local_addr().unwrap().port()
}

fn config(port: u16, other: u16) -> DiscoveryConfig {
    DiscoveryConfig {
        bind: SocketAddr::new(LOCAL, port),
        use_broadcast: false,
        targets: vec![SocketAddr::new(LOCAL, other)],
        interval: Duration::from_millis(300),
    }
}

fn wait_seen(rx: &Receiver<DiscoveryEvent>, device: &str, name: &str) -> (Announce, std::net::IpAddr) {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("not discovered in time") {
            DiscoveryEvent::Seen { announce, ip } if announce.device_id == device && announce.name == name => {
                return (announce, ip);
            }
            _ => {}
        }
    }
}

#[test]
fn two_pcs_discover_each_other_and_track_changes() {
    let (pa, pb) = (free_udp_port(), free_udp_port());
    let a = Announce::new(AnnounceKind::Hello, "dev-a", "Desk A", "PC-A", 50001, "aa");
    let b = Announce::new(AnnounceKind::Hello, "dev-b", "Desk B", "PC-B", 50002, "bb");
    let (ta, ra) = unbounded();
    let (tb, rb) = unbounded();
    let da = Discovery::start(config(pa, pb), a, ta, noop_waker()).expect("start A");
    let db = Discovery::start(config(pb, pa), b, tb, noop_waker()).expect("start B");

    // Each sees the other with name, computer name, message port and key.
    let (seen_b, ip_b) = wait_seen(&ra, "dev-b", "Desk B");
    assert_eq!(seen_b.host, "PC-B");
    assert_eq!(seen_b.port, 50002);
    assert_eq!(seen_b.key, "bb");
    assert_eq!(ip_b, LOCAL);
    let (seen_a, _) = wait_seen(&rb, "dev-a", "Desk A");
    assert_eq!(seen_a.port, 50001);

    // A renames itself and changes port: B hears about it right away.
    da.update(|x| {
        x.name = "Desk A (renamed)".into();
        x.port = 50111;
    });
    let (renamed, _) = wait_seen(&rb, "dev-a", "Desk A (renamed)");
    assert_eq!(renamed.port, 50111);

    // A never reports itself.
    let own = ra.try_iter().any(|e| matches!(e, DiscoveryEvent::Seen { ref announce, .. } if announce.device_id == "dev-a"));
    assert!(!own, "a PC must not list itself");

    // B closes: A gets a goodbye.
    db.stop();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut gone = false;
    while Instant::now() < deadline {
        if let Ok(DiscoveryEvent::Gone { device_id }) = ra.recv_timeout(Duration::from_millis(200))
            && device_id == "dev-b"
        {
            gone = true;
            break;
        }
    }
    assert!(gone, "goodbye not received");
}

#[test]
fn query_gets_an_immediate_answer_and_foreign_packets_are_ignored() {
    let port = free_udp_port();
    let me = Announce::new(AnnounceKind::Hello, "dev-q", "Queried", "PC-Q", 47821, "cc");
    let (tx, rx) = unbounded();
    let cfg = DiscoveryConfig {
        bind: SocketAddr::new(LOCAL, port),
        use_broadcast: false,
        targets: vec![],
        interval: Duration::from_secs(60),
    };
    let _d = Discovery::start(cfg, me, tx, noop_waker()).unwrap();

    let probe = UdpSocket::bind((LOCAL, 0)).unwrap();
    probe.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    // Garbage and packets from other software are ignored.
    probe.send_to(b"hello from another app", (LOCAL, port)).unwrap();
    probe.send_to(br#"{"app":"other","v":1}"#, (LOCAL, port)).unwrap();
    // A real query is answered with a hello.
    let q = Announce::new(AnnounceKind::Query, "dev-probe", "Probe", "PC-P", 1234, "dd");
    probe.send_to(&q.encode(), (LOCAL, port)).unwrap();
    let mut buf = [0u8; 2048];
    let (n, _) = probe.recv_from(&mut buf).expect("no answer to query");
    let answer = Announce::decode(&buf[..n]).expect("valid answer");
    assert_eq!(answer.kind, AnnounceKind::Hello);
    assert_eq!(answer.device_id, "dev-q");
    assert_eq!(answer.name, "Queried");

    // The query also lists the asking PC.
    let ev = rx.recv_timeout(Duration::from_secs(3)).expect("seen event");
    match ev {
        DiscoveryEvent::Seen { announce, .. } => assert_eq!(announce.device_id, "dev-probe"),
        other => panic!("unexpected {other:?}"),
    }
    assert!(rx.try_recv().is_err(), "foreign packets must not create devices");
}
