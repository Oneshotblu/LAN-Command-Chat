//! Helpers shared by the integration tests. Everything runs on 127.0.0.1 so the
//! tests never trigger a firewall prompt and never leave the machine.

#![allow(dead_code)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use lancc::crypto::Identity;
use lancc::discovery::Waker;
use lancc::protocol::HandshakeHello;
use lancc::transport::{Node, NodeEvent, TrustMap};

pub const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

pub fn noop_waker() -> Waker {
    Arc::new(|| {})
}

/// A messaging node listening on a free loopback port.
pub struct TestNode {
    pub node: Node,
    pub identity: Identity,
    pub rx: Receiver<NodeEvent>,
    pub addr: SocketAddr,
    pub trust: TrustMap,
}

pub fn start_node(name: &str) -> TestNode {
    let identity = Identity::generate();
    let trust: TrustMap = Arc::new(Mutex::new(HashMap::new()));
    let hello = Arc::new(Mutex::new(HandshakeHello {
        device_id: identity.device_id.clone(),
        name: name.into(),
        host: format!("{name}-HOST"),
        port: 0,
        os: lancc::protocol::this_os(),
    }));
    let (tx, rx) = unbounded();
    let node = Node::start(SocketAddr::new(LOCAL, 0), identity.clone(), hello.clone(), trust.clone(), tx, noop_waker());
    let port = match rx.recv_timeout(Duration::from_secs(5)).expect("listener event") {
        NodeEvent::Listening { port } => port,
        other => panic!("listener failed: {other:?}"),
    };
    hello.lock().unwrap().port = port;
    TestNode { node, identity, rx, addr: SocketAddr::new(LOCAL, port), trust }
}

/// Wait for the first event matching `pick`, ignoring others.
pub fn wait_for<T>(rx: &Receiver<NodeEvent>, secs: u64, mut pick: impl FnMut(&NodeEvent) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ev = rx.recv_timeout(left).expect("timed out waiting for event");
        if let Some(v) = pick(&ev) {
            return v;
        }
    }
}

/// Collect every event that arrives within `ms` milliseconds.
pub fn drain(rx: &Receiver<NodeEvent>, ms: u64) -> Vec<NodeEvent> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut v = Vec::new();
    while let Ok(ev) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        v.push(ev);
    }
    v
}

/// A fresh, empty folder under the system temp folder.
pub fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lancc-test-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&d).unwrap();
    d
}
