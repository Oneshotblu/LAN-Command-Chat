//! Sending any file (APK, EXE, ZIP…): streamed from disk, encrypted, written straight
//! to disk on arrival, byte-identical, with progress; then kept in (and removed from) history.

mod common;

use lancc::protocol::{MsgKind, WireMessage, sanitize_file_name};
use lancc::store::{MessageRecord, Status, Store};
use lancc::transport::{NodeEvent, SendTarget};

use common::{start_node, temp_dir, wait_for};

fn pseudo_random_file(path: &std::path::Path, len: usize) -> Vec<u8> {
    let mut s: u32 = 12345;
    let data: Vec<u8> = (0..len)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as u8
        })
        .collect();
    std::fs::write(path, &data).unwrap();
    data
}

#[test]
fn an_exe_arrives_byte_for_byte_on_disk() {
    let a = start_node("Sender");
    let b = start_node("Receiver");
    let work = temp_dir("files");
    let incoming = work.join("incoming");
    b.node.set_incoming_dir(incoming.clone());

    let src = work.join("tool setup.exe");
    let data = pseudo_random_file(&src, 1_300_000); // not compressible, ~22 chunks
    let msg = WireMessage {
        msg_id: "file-1".into(),
        kind: MsgKind::File,
        text: "the installer".into(),
        sent_at: lancc::now_ms(),
        image_mime: None,
        image_w: 0,
        image_h: 0,
        body_len: 0,
        reply_to: None,
        group_id: None,
        file_name: Some("tool setup.exe".into()),
        edit_of: None,
    };
    a.node.send_file(SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr }, msg, src.clone());

    let total = wait_for(&b.rx, 15, |e| match e {
        NodeEvent::IncomingStarted { kind, total, .. } => {
            assert_eq!(*kind, MsgKind::File);
            Some(*total)
        }
        _ => None,
    });
    assert_eq!(total, data.len() as u64);
    let mut last = 0;
    let (got, body, file) = wait_for(&b.rx, 30, |e| match e {
        NodeEvent::IncomingProgress { received, .. } => {
            assert!(*received >= last);
            last = *received;
            None
        }
        NodeEvent::Incoming { msg, body, file, .. } => Some((msg.clone(), body.clone(), file.clone())),
        _ => None,
    });
    assert_eq!(last, total, "progress reaches 100%");
    assert!(body.is_empty(), "files are not kept in memory");
    assert_eq!(got.file_name.as_deref(), Some("tool setup.exe"));
    assert_eq!(got.text, "the installer");
    let path = file.expect("file written to disk");
    assert!(path.starts_with(&incoming));
    assert_eq!(std::fs::read(&path).unwrap(), data, "byte-identical");

    let result = wait_for(&a.rx, 30, |e| match e {
        NodeEvent::SendDone { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));

    // The received file is moved into the history, found by name, and deleted with its message.
    let store = Store::open(&work.join("cfg")).unwrap();
    let (stored, size) = store.adopt_file("file-1", &sanitize_file_name("tool setup.exe"), &path).unwrap();
    assert_eq!(size, data.len() as u64);
    assert!(!path.exists(), "moved, not copied");
    assert_eq!(stored, store.file_path("file-1", "tool setup.exe"));
    store
        .insert_message(&MessageRecord {
            id: "file-1".into(),
            peer_id: "p".into(),
            outgoing: false,
            kind: MsgKind::File,
            text: "the installer".into(),
            image_file: None,
            image_w: 0,
            image_h: 0,
            image_bytes: size,
            status: Status::Received,
            error: String::new(),
            ts: 1,
            reply_to: None,
            reply_snippet: None,
            group_id: None,
            file_name: Some("tool setup.exe".into()),
            edited_at: 0,
        })
        .unwrap();
    assert_eq!(store.search("setup.exe", None, 10).unwrap().len(), 1, "searchable by file name");
    let again = Store::open(&work.join("cfg")).unwrap();
    assert_eq!(again.message("file-1").unwrap().file_name.as_deref(), Some("tool setup.exe"));
    assert!(again.delete_message("file-1", None).unwrap());
    assert!(!stored.exists(), "file removed with its message");
    let _ = std::fs::remove_dir_all(work);
}

#[test]
fn sent_files_are_kept_for_retry_and_missing_files_fail_cleanly() {
    let work = temp_dir("files-out");
    let store = Store::open(&work.join("cfg")).unwrap();
    let src = work.join("app-release.apk");
    let data = pseudo_random_file(&src, 70_000);
    let (copy, size) = store.copy_file_in("out-1", "app-release.apk", &src).unwrap();
    assert_eq!(size, 70_000);
    assert_eq!(std::fs::read(&copy).unwrap(), data);
    assert!(src.exists(), "the original stays where it was");

    // Sending a file that disappeared reports a failure instead of hanging.
    let a = start_node("A");
    let b = start_node("B");
    let msg = WireMessage {
        msg_id: "gone".into(),
        kind: MsgKind::File,
        text: String::new(),
        sent_at: 0,
        image_mime: None,
        image_w: 0,
        image_h: 0,
        body_len: 0,
        reply_to: None,
        group_id: None,
        file_name: Some("missing.zip".into()),
        edit_of: None,
    };
    a.node.send_file(SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr }, msg, work.join("missing.zip"));
    let result = wait_for(&a.rx, 15, |e| match e {
        NodeEvent::SendDone { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Err(lancc::transport::SendFailure::Other("the file is no longer there".into())));
    let _ = std::fs::remove_dir_all(work);
}
