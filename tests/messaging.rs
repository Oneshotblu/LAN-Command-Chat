//! Encrypted messaging between two nodes: delivery receipts, first-contact key
//! pinning, refusing a changed key, and clear failures when a PC is unreachable.

mod common;

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;

use lancc::protocol::{MsgKind, ReplyRef, WireMessage};
use lancc::transport::{NodeEvent, SendFailure, SendTarget};

use common::{LOCAL, start_node, wait_for};

fn text_message(id: &str, text: &str) -> WireMessage {
    WireMessage {
        msg_id: id.into(),
        kind: MsgKind::Text,
        text: text.into(),
        sent_at: lancc::now_ms(),
        image_mime: None,
        image_w: 0,
        image_h: 0,
        body_len: 0,
        reply_to: None,
        group_id: None,
        file_name: None,
        edit_of: None,
    }
}

#[test]
fn text_and_commands_arrive_with_delivery_receipt() {
    let a = start_node("Alice");
    let b = start_node("Bob");
    let command = "Run:\n```powershell\nGet-Process | Sort-Object CPU -Descending | Select -First 5\n```\n- **check** the top one";
    let mut msg = text_message("m1", command);
    msg.reply_to = Some(ReplyRef { msg_id: "older".into(), snippet: "what's slow?".into() });
    a.node.send(SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr }, msg.clone(), Arc::new(Vec::new()));

    // Bob receives exactly what was sent, and knows who sent it.
    let (from, got) = wait_for(&b.rx, 10, |e| match e {
        NodeEvent::Incoming { from, msg, .. } => Some((from.clone(), msg.clone())),
        _ => None,
    });
    assert_eq!(from.device_id, a.identity.device_id);
    assert_eq!(from.name, "Alice");
    assert_eq!(got.text, command);
    assert_eq!(got.reply_to, msg.reply_to);
    assert_eq!(lancc::markdown::code_blocks(&got.text), vec!["Get-Process | Sort-Object CPU -Descending | Select -First 5"]);

    // Alice gets "Delivered".
    let result = wait_for(&a.rx, 10, |e| match e {
        NodeEvent::SendDone { msg_id, result, .. } if msg_id == "m1" => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));

    // Both sides pinned each other's real key on first contact.
    assert_eq!(a.trust.lock().unwrap().get(&b.identity.device_id), Some(&b.identity.public));
    assert_eq!(b.trust.lock().unwrap().get(&a.identity.device_id), Some(&a.identity.public));
}

#[test]
fn many_messages_in_both_directions() {
    let a = start_node("A");
    let b = start_node("B");
    for i in 0..10 {
        a.node.send(
            SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr },
            text_message(&format!("ab{i}"), &format!("hello {i}")),
            Arc::new(Vec::new()),
        );
        b.node.send(
            SendTarget { device_id: a.identity.device_id.clone(), addr: a.addr },
            text_message(&format!("ba{i}"), &format!("hi {i}")),
            Arc::new(Vec::new()),
        );
    }
    let mut got_b = 0;
    let mut done_a = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while (got_b < 10 || done_a < 10) && std::time::Instant::now() < deadline {
        for ev in b.rx.try_iter() {
            if matches!(ev, NodeEvent::Incoming { .. }) {
                got_b += 1;
            }
        }
        for ev in a.rx.try_iter() {
            if let NodeEvent::SendDone { result, msg_id, .. } = ev
                && msg_id.starts_with("ab")
            {
                assert_eq!(result, Ok(()));
                done_a += 1;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(got_b, 10);
    assert_eq!(done_a, 10);
}

#[test]
fn changed_key_is_refused_on_both_sides() {
    let a = start_node("A");
    let b = start_node("B");
    // Bob already trusts a *different* key for Alice's device id (as if someone impersonates her).
    let other = lancc::crypto::Identity::generate();
    b.trust.lock().unwrap().insert(a.identity.device_id.clone(), other.public.clone());

    a.node.send(
        SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr },
        text_message("m-x", "should not arrive"),
        Arc::new(Vec::new()),
    );
    let result = wait_for(&a.rx, 10, |e| match e {
        NodeEvent::SendDone { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Err(SendFailure::Rejected("key_changed".into())));
    wait_for(&b.rx, 5, |e| matches!(e, NodeEvent::KeyMismatch { .. }).then_some(()));
    assert!(common::drain(&b.rx, 300).iter().all(|e| !matches!(e, NodeEvent::Incoming { .. })));

    // And the sender refuses when the *receiver's* key changed.
    a.trust.lock().unwrap().insert(b.identity.device_id.clone(), other.public.clone());
    a.node.send(
        SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr },
        text_message("m-y", "nope"),
        Arc::new(Vec::new()),
    );
    let result = wait_for(&a.rx, 10, |e| match e {
        NodeEvent::SendDone { msg_id, result, .. } if msg_id == "m-y" => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Err(SendFailure::KeyChanged));
}

#[test]
fn wrong_device_at_address_is_detected() {
    let a = start_node("A");
    let b = start_node("B");
    a.node.send(SendTarget { device_id: "someone-else".into(), addr: b.addr }, text_message("m-w", "x"), Arc::new(Vec::new()));
    let result = wait_for(&a.rx, 10, |e| match e {
        NodeEvent::SendDone { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Err(SendFailure::WrongDevice));
}

#[test]
fn closed_app_gives_a_friendly_failure() {
    let a = start_node("A");
    // A port with nothing listening.
    let port = TcpListener::bind((LOCAL, 0)).unwrap().local_addr().unwrap().port();
    a.node.send(
        SendTarget { device_id: "ghost".into(), addr: SocketAddr::new(LOCAL, port) },
        text_message("m-z", "anyone?"),
        Arc::new(Vec::new()),
    );
    let result = wait_for(&a.rx, 15, |e| match e {
        NodeEvent::SendDone { result, .. } => Some(result.clone()),
        _ => None,
    });
    let err = result.expect_err("must fail");
    assert!(matches!(err, SendFailure::Refused | SendFailure::Timeout), "{err:?}");
    let text = err.friendly("Lab PC");
    assert!(text.contains("Lab PC"));
}

#[test]
fn port_in_use_is_reported() {
    let busy = TcpListener::bind((LOCAL, 0)).unwrap();
    let port = busy.local_addr().unwrap().port();
    let (tx, rx) = crossbeam_channel::unbounded();
    let id = lancc::crypto::Identity::generate();
    let hello = std::sync::Arc::new(std::sync::Mutex::new(lancc::protocol::HandshakeHello {
        device_id: id.device_id.clone(),
        name: "x".into(),
        host: "x".into(),
        port,
        os: lancc::protocol::this_os(),
    }));
    let _node = lancc::transport::Node::start(
        SocketAddr::new(LOCAL, port),
        id,
        hello,
        Default::default(),
        tx,
        common::noop_waker(),
    );
    match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap() {
        NodeEvent::ListenFailed { in_use, .. } => assert!(in_use),
        other => panic!("expected ListenFailed, got {other:?}"),
    }
}

#[test]
fn delete_for_everyone_notice_reaches_the_other_device() {
    let a = start_node("A");
    let b = start_node("B");
    let notice = WireMessage::delete_notice("message-to-remove");
    a.node.send(SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr }, notice.clone(), Arc::new(Vec::new()));
    let (from, got) = wait_for(&b.rx, 10, |e| match e {
        NodeEvent::Incoming { from, msg, .. } => Some((from.device_id.clone(), msg.clone())),
        _ => None,
    });
    assert_eq!(from, a.identity.device_id);
    assert_eq!(got.kind, MsgKind::Delete);
    assert_eq!(got.text, "message-to-remove");
    let result = wait_for(&a.rx, 10, |e| match e {
        NodeEvent::SendDone { msg_id, result, .. } if *msg_id == notice.msg_id => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn edit_notice_carries_the_new_text() {
    let a = start_node("A");
    let b = start_node("B");
    let notice = WireMessage::edit_notice("msg-42", "Get-Service WAS | Restart-Service");
    a.node.send(SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr }, notice.clone(), Arc::new(Vec::new()));
    let got = wait_for(&b.rx, 10, |e| match e {
        NodeEvent::Incoming { msg, .. } => Some(msg.clone()),
        _ => None,
    });
    assert_eq!(got.kind, MsgKind::Edit);
    assert_eq!(got.edit_of.as_deref(), Some("msg-42"));
    assert_eq!(got.text, "Get-Service WAS | Restart-Service");
    let result = wait_for(&a.rx, 10, |e| match e {
        NodeEvent::SendDone { msg_id, result, .. } if *msg_id == notice.msg_id => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
}
