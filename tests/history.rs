//! Local history: settings, identity, trusted devices, messages and images survive
//! a restart, search works, and the history folder can be moved.

mod common;

use lancc::protocol::MsgKind;
use lancc::store::{MessageRecord, PeerRecord, Status, Store, ThemeChoice};

use common::temp_dir;

fn msg(id: &str, peer: &str, outgoing: bool, text: &str, ts: i64) -> MessageRecord {
    MessageRecord {
        id: id.into(),
        peer_id: peer.into(),
        outgoing,
        kind: MsgKind::Text,
        text: text.into(),
        image_file: None,
        image_w: 0,
        image_h: 0,
        image_bytes: 0,
        status: if outgoing { Status::Sending } else { Status::Received },
        error: String::new(),
        ts,
        reply_to: None,
        reply_snippet: None,
        group_id: None,
        file_name: None,
        edited_at: 0,
    }
}

#[test]
fn everything_survives_a_restart() {
    let dir = temp_dir("history");
    let (identity, image_file);
    {
        let store = Store::open(&dir).unwrap();
        identity = store.identity().unwrap();

        let mut s = store.load_settings();
        s.display_name = "Ops Desk".into();
        s.port = 50555;
        s.theme = ThemeChoice::Dark;
        s.do_not_disturb = true;
        store.save_settings(&s).unwrap();

        store
            .upsert_peer(&PeerRecord {
                device_id: "peer-1".into(),
                name: "Build Server".into(),
                host: "BUILD-01".into(),
                ip: "192.168.1.40".into(),
                port: 47821,
                key: vec![7; 32],
                verified: true,
                first_seen: 1,
                last_seen: 2,
                last_activity: 3,
                os: String::new(),
                mac: String::new(),
            })
            .unwrap();

        store.insert_message(&msg("a", "peer-1", false, "Is **IIS** running?", 1000)).unwrap();
        store.insert_message(&msg("b", "peer-1", true, "```\niisreset /status\n```", 2000)).unwrap();
        store.insert_message(&msg("c", "peer-2", false, "100% done_ok", 3000)).unwrap();
        store.set_status("b", Status::Delivered, "").unwrap();

        let shot = lancc::imaging::prepare(&lancc::imaging::sample_screenshot(640, 400, 1)).unwrap();
        image_file = store.save_image("img", &shot.bytes, shot.mime).unwrap();
        let mut m = msg("img", "peer-1", false, "screenshot of the error", 4000);
        m.kind = MsgKind::Image;
        m.image_file = Some(image_file.clone());
        store.insert_message(&m).unwrap();
    }

    // "Restart": open the same folder again.
    let store = Store::open(&dir).unwrap();
    let again = store.identity().unwrap();
    assert_eq!(again.device_id, identity.device_id, "identity is stable");
    assert_eq!(again.public, identity.public);

    let s = store.load_settings();
    assert_eq!(s.display_name, "Ops Desk");
    assert_eq!(s.port, 50555);
    assert_eq!(s.theme, ThemeChoice::Dark);
    assert!(s.do_not_disturb);

    let peers = store.peers().unwrap();
    assert_eq!(peers.len(), 1);
    assert!(peers[0].verified);
    assert_eq!(peers[0].key, vec![7; 32]);

    let conv = store.conversation("peer-1", 100).unwrap();
    let ids: Vec<&str> = conv.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "img"], "oldest first");
    assert_eq!(conv[1].status, Status::Delivered);
    assert!(store.read_image(&image_file).is_some(), "image kept on disk");

    // Search: case-insensitive, across conversations, or limited to one.
    assert_eq!(store.search("iisreset", None, 10).unwrap().len(), 1);
    assert_eq!(store.search("IIS", None, 10).unwrap().len(), 2);
    assert_eq!(store.search("iis", Some("peer-2"), 10).unwrap().len(), 0);
    assert_eq!(store.search("100%", None, 10).unwrap().len(), 1, "% is literal");
    assert_eq!(store.search("_ok", None, 10).unwrap().len(), 1, "_ is literal");
    assert_eq!(store.search("o_k", None, 10).unwrap().len(), 0);
    assert!(store.search("   ", None, 10).unwrap().is_empty());
    let newest_first = store.search("i", None, 10).unwrap();
    assert!(newest_first.windows(2).all(|w| w[0].ts >= w[1].ts));

    // Limit keeps the latest messages.
    let last_two = store.conversation("peer-1", 2).unwrap();
    assert_eq!(last_two.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["b", "img"]);

    // How much history to read to reach a found message (newest = 0).
    assert_eq!(store.messages_newer_than("peer-1", "img"), Some(0));
    assert_eq!(store.messages_newer_than("peer-1", "a"), Some(2));
    assert_eq!(store.messages_newer_than("peer-2", "c"), Some(0), "separate conversations");

    // Clearing a conversation removes its messages and images.
    store.clear_conversation("peer-1").unwrap();
    assert!(store.conversation("peer-1", 100).unwrap().is_empty());
    assert!(store.read_image(&image_file).is_none());
    assert_eq!(store.message_count(), 1);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn history_folder_can_be_moved() {
    let dir = temp_dir("cfg");
    let new_dir = temp_dir("moved").join("History");
    let file;
    {
        let mut store = Store::open(&dir).unwrap();
        store.insert_message(&msg("x", "p", true, "keep me", 1)).unwrap();
        file = store.save_image("pic", b"\x89PNG fake", "image/png").unwrap();
        store.move_history(&new_dir).unwrap();
        assert_eq!(store.history_dir(), Some(new_dir.as_path()));
        assert_eq!(store.conversation("p", 10).unwrap().len(), 1);
    }
    assert!(new_dir.join("history.db").exists());
    assert!(new_dir.join("images").join(&file).exists());
    // The new folder is remembered.
    let store = Store::open(&dir).unwrap();
    assert_eq!(store.history_dir(), Some(new_dir.as_path()));
    assert_eq!(store.search("keep", None, 10).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn messages_can_be_deleted_and_devices_removed() {
    let dir = temp_dir("delete");
    {
        let store = Store::open(&dir).unwrap();
        store.insert_message(&msg("keep", "peer-a", true, "keep me", 1)).unwrap();
        store.insert_message(&msg("gone", "peer-a", false, "delete me", 2)).unwrap();
        store.insert_message(&msg("other", "peer-b", false, "not yours", 3)).unwrap();
        let pic = store.save_image("pic", b"\x89PNG fake", "image/png").unwrap();
        let mut m = msg("pic", "peer-a", false, "", 4);
        m.kind = MsgKind::Image;
        m.image_file = Some(pic.clone());
        store.insert_message(&m).unwrap();

        // A device can only delete messages in its own conversation.
        assert!(!store.delete_message("other", Some("peer-a")).unwrap());
        assert!(store.delete_message("gone", Some("peer-a")).unwrap());
        assert!(store.delete_message("pic", None).unwrap());
        assert!(store.read_image(&pic).is_none(), "picture removed with its message");
        assert!(!store.delete_message("gone", None).unwrap(), "already gone");
        assert!(store.search("delete me", None, 10).unwrap().is_empty());

        // Deletions for an offline device wait in a queue.
        store.add_pending_delete("peer-a", "gone").unwrap();
        store.add_pending_delete("peer-a", "gone").unwrap();
        store.add_pending_delete("peer-b", "x").unwrap();

        // Removing a device hides it and forgets it.
        store
            .upsert_peer(&PeerRecord {
                device_id: "peer-b".into(),
                name: "Old laptop".into(),
                host: "OLD".into(),
                ip: "192.168.1.9".into(),
                port: 47821,
                key: vec![1; 32],
                verified: true,
                first_seen: 1,
                last_seen: 1,
                last_activity: 1,
                os: String::new(),
                mac: String::new(),
            })
            .unwrap();
        store.remove_peer("peer-b", true).unwrap();
    }
    let store = Store::open(&dir).unwrap();
    assert_eq!(store.conversation("peer-a", 10).unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["keep"]);
    assert_eq!(store.pending_deletes(), vec![("peer-a".to_string(), "gone".to_string())]);
    store.remove_pending_delete("peer-a", "gone").unwrap();
    assert!(store.pending_deletes().is_empty());
    assert!(store.peers().unwrap().is_empty());
    assert!(store.hidden_peers().contains("peer-b"));
    assert!(store.conversation("peer-b", 10).unwrap().is_empty(), "history deleted with the device");
    store.set_peer_hidden("peer-b", false).unwrap();
    assert!(store.hidden_peers().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn messages_can_be_edited_and_edits_wait_for_offline_devices() {
    let dir = temp_dir("edit");
    {
        let store = Store::open(&dir).unwrap();
        store.insert_message(&msg("mine", "peer-a", true, "ipconfig /al", 1)).unwrap();
        store.insert_message(&msg("theirs", "peer-a", false, "hello", 2)).unwrap();
        store.insert_message(&msg("other", "peer-b", false, "not yours", 3)).unwrap();

        // I edit my own message.
        assert!(store.edit_message("mine", None, Some(true), "ipconfig /all", 100).unwrap());
        // The other device may only edit messages it sent me, in its own conversation.
        assert!(!store.edit_message("mine", Some("peer-a"), Some(false), "hacked", 101).unwrap());
        assert!(!store.edit_message("other", Some("peer-a"), Some(false), "hacked", 102).unwrap());
        assert!(store.edit_message("theirs", Some("peer-a"), Some(false), "hello again", 103).unwrap());
        assert!(!store.edit_message("missing", None, None, "x", 104).unwrap());

        store.add_pending_edit("peer-a", "mine").unwrap();
        store.add_pending_edit("peer-a", "mine").unwrap();
    }
    let store = Store::open(&dir).unwrap();
    let mine = store.message("mine").unwrap();
    assert_eq!(mine.text, "ipconfig /all");
    assert_eq!(mine.edited_at, 100);
    assert_eq!(store.message("theirs").unwrap().text, "hello again");
    assert_eq!(store.message("other").unwrap().edited_at, 0, "untouched");
    assert_eq!(store.search("ipconfig /all", None, 10).unwrap().len(), 1, "search finds the new text");
    assert_eq!(store.pending_edits(), vec![("peer-a".to_string(), "mine".to_string())]);
    // Deleting the message drops its queued edit too.
    store.delete_message("mine", None).unwrap();
    assert!(store.pending_edits().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn history_from_older_versions_is_upgraded_without_losing_anything() {
    let dir = temp_dir("upgrade");
    let hist = dir.join("History");
    std::fs::create_dir_all(&hist).unwrap();
    {
        // The table as the first version created it (no file_name / edited_at columns).
        let c = rusqlite::Connection::open(hist.join("history.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE messages (id TEXT PRIMARY KEY, peer_id TEXT NOT NULL, outgoing INTEGER NOT NULL, kind TEXT NOT NULL,
               text TEXT NOT NULL, image_file TEXT, image_w INTEGER NOT NULL DEFAULT 0, image_h INTEGER NOT NULL DEFAULT 0,
               image_bytes INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL, error TEXT NOT NULL DEFAULT '', ts INTEGER NOT NULL,
               reply_to TEXT, reply_snippet TEXT, group_id TEXT);
             INSERT INTO messages(id,peer_id,outgoing,kind,text,status,ts) VALUES('old','p',1,'text','from version 1','delivered',5);",
        )
        .unwrap();
    }
    let store = Store::open(&dir).unwrap();
    let m = store.message("old").expect("old message still there");
    assert_eq!(m.text, "from version 1");
    assert_eq!(m.edited_at, 0);
    assert_eq!(m.file_name, None);
    assert!(store.edit_message("old", None, Some(true), "edited later", 9).unwrap());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn search_also_runs_on_a_read_only_connection() {
    let dir = temp_dir("search-ro");
    let store = Store::open(&dir).unwrap();
    store.insert_message(&msg("a", "peer-1", false, "Is IIS running?", 1000)).unwrap();
    store.insert_message(&msg("b", "peer-2", false, "IIS reset", 2000)).unwrap();
    store.insert_message(&msg("c", "peer-2", false, "something else", 3000)).unwrap();
    let db = store.history_file().expect("history file on disk");
    let rows = Store::search_readonly(&db, "IIS", None, 10).unwrap();
    assert_eq!(rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["b", "a"], "newest first");
    assert_eq!(Store::search_readonly(&db, "IIS", Some("peer-1"), 10).unwrap().len(), 1, "one conversation");
    assert_eq!(Store::search_readonly(&db, "IIS", None, 1).unwrap().len(), 1, "limit kept");
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}
