//! Wire formats. All structures are JSON; binary bodies (images) follow a message
//! header as encrypted chunks.

use serde::{Deserialize, Serialize};

/// Marker so stray UDP packets from other software are ignored.
pub const APP_TAG: &str = "lancc";
/// Protocol version.
pub const PROTOCOL_VERSION: u32 = 1;
/// Largest image body we accept (bytes).
pub const MAX_BODY: u64 = 64 * 1024 * 1024;
/// Largest file we send or accept (bytes). Files are streamed to disk, never held in memory.
pub const MAX_FILE: u64 = 4 * 1024 * 1024 * 1024;

/// Make a received file name safe to save: no folders, no characters Windows or
/// Android refuse, no hidden/"dot" names, reasonable length.
pub fn sanitize_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    s = s.trim().trim_matches('.').trim().to_string();
    if s.chars().count() > 150 {
        let (stem, ext) = match s.rfind('.') {
            Some(i) if s.len() - i <= 12 => (s[..i].to_string(), s[i..].to_string()),
            _ => (s.clone(), String::new()),
        };
        s = format!("{}{}", stem.chars().take(150 - ext.chars().count()).collect::<String>(), ext);
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    if s.is_empty() || reserved.contains(&stem.as_str()) {
        s = format!("file-{s}");
    }
    if s == "file-" { "file".to_string() } else { s }
}
/// Plain-text bytes per encrypted frame (Noise frames are at most 65535 bytes).
pub const CHUNK: usize = 60_000;

/// What a discovery packet means.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AnnounceKind {
    /// "I'm here" — sent periodically and in reply to a query.
    Hello,
    /// "Who's there?" — everyone answers with a hello.
    Query,
    /// "I'm closing" — mark me offline right away.
    Bye,
}

/// UDP discovery announcement.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Announce {
    pub app: String,
    pub v: u32,
    pub kind: AnnounceKind,
    pub device_id: String,
    /// Display name chosen in Settings.
    pub name: String,
    /// Windows computer name.
    pub host: String,
    /// TCP port where this PC accepts messages.
    pub port: u16,
    /// Hex X25519 public key (verified again during the encrypted handshake).
    pub key: String,
    /// What kind of device: "windows", "android" (empty from versions before 1.0.9).
    #[serde(default)]
    pub os: String,
    /// This device's IPv4 addresses, so others can list every way to reach it (two network
    /// cards…). Empty from versions before 1.0.15.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addrs: Vec<String>,
    /// Remote control of this device is protected by two-step verification (authenticator code).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub two_fa: bool,
    /// This device is in Do Not Disturb (others show its dot orange).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dnd: bool,
    /// MAC address of the network card on the LAN ("AA:BB:CC:DD:EE:FF"), so others can turn
    /// this PC on with Wake-on-LAN. Empty on phones and from versions before 1.3.4.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mac: String,
    /// This PC can share one app ("Single app"). Absent from older versions and from phones.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub apps: bool,
}

impl Announce {
    pub fn new(kind: AnnounceKind, device_id: &str, name: &str, host: &str, port: u16, key: &str) -> Self {
        Announce {
            app: APP_TAG.into(),
            v: PROTOCOL_VERSION,
            kind,
            device_id: device_id.into(),
            name: name.into(),
            host: host.into(),
            port,
            key: key.into(),
            os: this_os(),
            addrs: Vec::new(),
            two_fa: false,
            dnd: false,
            mac: String::new(),
            apps: false,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("serialize announce")
    }

    /// Parse a packet; returns `None` for anything that isn't ours.
    pub fn decode(bytes: &[u8]) -> Option<Announce> {
        let a: Announce = serde_json::from_slice(bytes).ok()?;
        if a.app != APP_TAG || a.device_id.is_empty() || a.device_id.len() > 64 {
            return None;
        }
        Some(a)
    }
}

/// Exchanged inside the encrypted handshake so each side learns who the other is.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct HandshakeHello {
    pub device_id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// What kind of device: "windows", "android" (empty from versions before 1.0.9).
    #[serde(default)]
    pub os: String,
}

/// This device's kind, as sent to the others: "android", "windows", "linux"…
pub fn this_os() -> String {
    if cfg!(target_os = "android") { "android".into() } else { std::env::consts::OS.into() }
}

/// Kind of chat message.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MsgKind {
    /// Formatted text (light Markdown; commands are fenced code blocks).
    Text,
    /// An image (screenshot) with an optional caption in `text`.
    Image,
    /// "Delete this message for everyone": `text` holds the id of the message to remove
    /// from the receiver's history. Never shown or stored as a message itself.
    Delete,
    /// Any file (APK, EXE, ZIP…): `file_name` holds its name, the body its bytes,
    /// `text` an optional caption.
    File,
    /// "This message was edited": `edit_of` holds the id of the message, `text` its new text.
    /// Never shown or stored as a message itself.
    Edit,
    /// Opens a remote screen-sharing session (see `remote`): `text` holds the request.
    /// The connection then stays open for screen images and mouse/keyboard input.
    Remote,
}

impl MsgKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            MsgKind::Text => "text",
            MsgKind::Image => "image",
            MsgKind::Delete => "delete",
            MsgKind::File => "file",
            MsgKind::Edit => "edit",
            MsgKind::Remote => "remote",
        }
    }
    pub fn parse(s: &str) -> MsgKind {
        match s {
            "image" => MsgKind::Image,
            "delete" => MsgKind::Delete,
            "file" => MsgKind::File,
            "edit" => MsgKind::Edit,
            "remote" => MsgKind::Remote,
            _ => MsgKind::Text,
        }
    }
}

impl WireMessage {
    /// A "delete for everyone" notice for message `target_id`.
    pub fn delete_notice(target_id: &str) -> WireMessage {
        WireMessage {
            msg_id: uuid::Uuid::new_v4().simple().to_string(),
            kind: MsgKind::Delete,
            text: target_id.to_string(),
            sent_at: crate::now_ms(),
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

    /// An "edited" notice: message `target_id` now reads `new_text`.
    pub fn edit_notice(target_id: &str, new_text: &str) -> WireMessage {
        let mut m = WireMessage::delete_notice(target_id);
        m.kind = MsgKind::Edit;
        m.text = new_text.to_string();
        m.edit_of = Some(target_id.to_string());
        m
    }
}

/// Short quote of the message being answered.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ReplyRef {
    pub msg_id: String,
    pub snippet: String,
}

/// Header of one chat message, sent encrypted. An image body of `body_len`
/// bytes follows in encrypted chunks.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct WireMessage {
    pub msg_id: String,
    pub kind: MsgKind,
    pub text: String,
    pub sent_at: i64,
    #[serde(default)]
    pub image_mime: Option<String>,
    #[serde(default)]
    pub image_w: u32,
    #[serde(default)]
    pub image_h: u32,
    #[serde(default)]
    pub body_len: u64,
    #[serde(default)]
    pub reply_to: Option<ReplyRef>,
    /// Shared id when one message was sent to several PCs at once.
    #[serde(default)]
    pub group_id: Option<String>,
    /// Original name of a sent file (kind `File`).
    #[serde(default)]
    pub file_name: Option<String>,
    /// Id of the message an `Edit` notice changes.
    #[serde(default)]
    pub edit_of: Option<String>,
}

/// Receiver's answer after the whole message arrived.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    pub msg_id: String,
    pub ok: bool,
    #[serde(default)]
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announce_carries_addresses_and_two_step_and_old_ones_still_parse() {
        let mut a = Announce::new(AnnounceKind::Hello, "abc", "Desk", "DESK-PC", 47821, "00ff");
        a.addrs = vec!["192.168.1.40".into(), "10.0.0.40".into()];
        a.two_fa = true;
        a.dnd = true;
        a.mac = "AA:BB:CC:DD:EE:FF".into();
        a.apps = true;
        let back = Announce::decode(&a.encode()).unwrap();
        assert_eq!(back.addrs, a.addrs);
        assert!(back.two_fa && back.dnd && back.apps);
        assert_eq!(back.mac, a.mac);
        // From a version before 1.0.15: no addresses, no two-step flag.
        let old = br#"{"app":"lancc","v":1,"kind":"hello","device_id":"x","name":"n","host":"h","port":1,"key":"00"}"#;
        let o = Announce::decode(old).expect("old announcements still parse");
        assert!(o.addrs.is_empty() && !o.two_fa && !o.dnd && o.mac.is_empty() && !o.apps);
        // Nothing extra is sent when there's nothing to say.
        let plain = Announce::new(AnnounceKind::Hello, "abc", "Desk", "DESK-PC", 47821, "00ff").encode();
        let text = String::from_utf8(plain).unwrap();
        assert!(!text.contains("addrs") && !text.contains("two_fa") && !text.contains("dnd") && !text.contains("mac") && !text.contains("apps"));
    }

    #[test]
    fn announce_round_trip_and_rejects_foreign() {
        let a = Announce::new(AnnounceKind::Hello, "abc", "Desk", "DESK-PC", 47821, "00ff");
        let back = Announce::decode(&a.encode()).unwrap();
        assert_eq!(a, back);
        assert!(Announce::decode(b"{\"app\":\"other\"}").is_none());
        assert!(Announce::decode(b"garbage").is_none());
    }

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(sanitize_file_name("app-release.apk"), "app-release.apk");
        assert_eq!(sanitize_file_name("..\\..\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(sanitize_file_name("/etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("a<b>c:d.txt"), "a_b_c_d.txt");
        assert_eq!(sanitize_file_name(".."), "file");
        assert_eq!(sanitize_file_name(""), "file");
        assert_eq!(sanitize_file_name("CON.txt"), "file-CON.txt");
        let long = format!("{}.zip", "x".repeat(400));
        let s = sanitize_file_name(&long);
        assert!(s.ends_with(".zip") && s.chars().count() <= 150);
    }

    #[test]
    fn delete_notice_round_trip() {
        let d = WireMessage::delete_notice("abc123");
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"kind\":\"delete\""));
        let back: WireMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, MsgKind::Delete);
        assert_eq!(back.text, "abc123");
        assert_ne!(back.msg_id, "abc123");
        assert_eq!(MsgKind::parse("delete"), MsgKind::Delete);
    }
}
