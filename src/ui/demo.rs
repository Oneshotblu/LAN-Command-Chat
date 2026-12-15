//! Sample data for `--demo` and `--screenshot`: nothing touches the network or disk.

use lancc::crypto::Identity;
use lancc::imaging;
use lancc::protocol::MsgKind;
use lancc::store::{MessageRecord, PeerRecord, Status};

use super::app::{App, Peer};

pub fn populate(app: &mut App) {
    let now = lancc::now_ms();
    let min = 60_000i64;
    app.set_my_ip("192.168.1.20");
    app.set_display_name("OPS-DESK");

    let peers = [
        ("demo-build", "Build Server", "BUILD-01", "192.168.1.40", true, true, now - 3 * min, 0, "windows"),
        ("demo-laptop", "Design Laptop", "LAPTOP-7Q2", "192.168.1.57", true, false, now - 25 * min, 2, "windows"),
        ("demo-reception", "Reception Phone", "Pixel 8", "192.168.1.23", true, false, 0, 0, "android"),
        ("demo-lab", "Lab PC 3", "LAB-PC-03", "192.168.1.112", false, true, now - 26 * 60 * min, 0, "windows"),
    ];
    for (id, name, host, ip, online, verified, activity, unread, os) in peers {
        let rec = PeerRecord {
            device_id: id.into(),
            name: name.into(),
            host: host.into(),
            ip: ip.into(),
            port: lancc::DEFAULT_MESSAGE_PORT,
            key: Identity::generate().public,
            verified,
            first_seen: now - 30 * 24 * 60 * min,
            last_seen: if online { now } else { now - 26 * 60 * min },
            last_activity: activity,
            os: os.to_string(),
            mac: String::new(),
        };
        let _ = app.store().upsert_peer(&rec);
        let mut p = Peer::new(rec);
        p.demo_online = online;
        p.unread = unread;
        if id == "demo-laptop" {
            p.dnd = true; // its dot is orange
        }
        if id == "demo-build" {
            // Two network cards, and remote control protected by an authenticator code.
            let now = std::time::Instant::now();
            p.addrs = vec![(ip.parse().unwrap(), now), ("10.10.0.40".parse().unwrap(), now)];
            p.two_fa = true;
        }
        app.peers_mut().push(p);
    }

    let shot = imaging::sample_screenshot(1280, 720, 7);
    let prepared = imaging::prepare(&shot).expect("sample image");
    let shot_file = app.store().save_image("demo-shot", &prepared.bytes, prepared.mime).ok();

    let msgs: Vec<(i64, bool, &str, bool)> = vec![
        (now - 24 * 60 * min - 30 * min, false, "Can you send me the path of the deploy script?", false),
        (now - 24 * 60 * min - 28 * min, true, "Here it is: `D:\\deploy\\run-deploy.ps1`", false),
        (
            now - 14 * min,
            false,
            "Deploy failed on step 3 — the **IIS app pool** won't start. Can you check the services on your side?",
            false,
        ),
        (
            now - 12 * min,
            true,
            "Sure. Run this on the server and send me the output:\n```powershell\nGet-Service -Name W3SVC, WAS | Format-Table Name, Status, StartType\n```",
            false,
        ),
        (now - 9 * min, false, "Here's what I get", true),
        (
            now - 6 * min,
            true,
            "**WAS** is stopped, that's the problem. Fix:\n1. Start the service\n2. Restart IIS\n```powershell\nStart-Service WAS\niisreset /restart\n```\nThen check `http://localhost/health` again.",
            false,
        ),
        (
            now - 3 * min,
            false,
            "That did it — everything is green now. Thanks! Can you also restart the agent on your PC?
```powershell
Restart-Service -Name Spooler -PassThru
```",
            false,
        ),
    ];
    for (i, (ts, outgoing, text, image)) in msgs.into_iter().enumerate() {
        let rec = MessageRecord {
            id: if image { "demo-shot".into() } else { format!("demo-{i}") },
            peer_id: "demo-build".into(),
            outgoing,
            kind: if image { MsgKind::Image } else { MsgKind::Text },
            text: text.into(),
            image_file: if image { shot_file.clone() } else { None },
            image_w: if image { prepared.width } else { 0 },
            image_h: if image { prepared.height } else { 0 },
            image_bytes: if image { prepared.bytes.len() as u64 } else { 0 },
            status: if outgoing { Status::Delivered } else { Status::Received },
            error: String::new(),
            ts,
            reply_to: None,
            reply_snippet: None,
            group_id: None,
            file_name: None,
            edited_at: if i == 5 { ts + 60_000 } else { 0 },
        };
        let _ = app.store().insert_message(&rec);
    }
    // A file sent as is (APK, EXE, ZIP… are all sent like this).
    let file = MessageRecord {
        id: "demo-file".into(),
        peer_id: "demo-build".into(),
        outgoing: false,
        kind: MsgKind::File,
        text: "Hotfix package for the build server".into(),
        image_file: None,
        image_w: 0,
        image_h: 0,
        image_bytes: 4_718_592,
        status: Status::Received,
        error: String::new(),
        ts: now - 2 * min,
        reply_to: None,
        reply_snippet: None,
        group_id: None,
        file_name: Some("deploy-hotfix-2.4.1.zip".into()),
        edited_at: 0,
    };
    let _ = app.store().insert_message(&file);
    let laptop = [
        (now - 27 * min, "Is the shared printer back online?"),
        (now - 25 * min, "Also: what's the command to flush DNS again?"),
    ];
    for (i, (ts, text)) in laptop.into_iter().enumerate() {
        let rec = MessageRecord {
            id: format!("demo-l{i}"),
            peer_id: "demo-laptop".into(),
            outgoing: false,
            kind: MsgKind::Text,
            text: text.into(),
            image_file: None,
            image_w: 0,
            image_h: 0,
            image_bytes: 0,
            status: Status::Received,
            error: String::new(),
            ts,
            reply_to: None,
            reply_snippet: None,
            group_id: None,
            file_name: None,
            edited_at: 0,
        };
        let _ = app.store().insert_message(&rec);
    }
    let _ = app.identity();
    app.enable_demo_bot();
    app.open_conversation("demo-build");
    app.set_composer_text("");
}
