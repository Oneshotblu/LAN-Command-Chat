//! Local storage in SQLite. Nothing is ever uploaded.
//!
//! * `config.db` (in `%APPDATA%\LAN Command Chat`): settings, this PC's identity and
//!   the devices it trusts.
//! * `history.db` + `images\` (in the history folder chosen in Settings): messages
//!   and received/sent screenshots, searchable.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::crypto::{Identity, from_hex, to_hex};
use crate::protocol::MsgKind;

/// Light, dark, or follow Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeChoice::System => "system",
            ThemeChoice::Light => "light",
            ThemeChoice::Dark => "dark",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "light" => ThemeChoice::Light,
            "dark" => ThemeChoice::Dark,
            _ => ThemeChoice::System,
        }
    }
}

/// Everything on the Settings screen (plus Do Not Disturb, which is remembered).
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub display_name: String,
    pub history_dir: PathBuf,
    pub launch_at_startup: bool,
    pub port: u16,
    pub theme: ThemeChoice,
    pub do_not_disturb: bool,
    pub notifications: bool,
    /// Home bot (Home Assistant on the LAN): on/off, address, access token, language.
    pub home_enabled: bool,
    pub home_url: String,
    pub home_token: String,
    pub home_language: String,
    /// Remote control: accept screen-sharing requests from other computers.
    pub remote_allowed: bool,
    /// Remote control: master password (salted hash, empty = none).
    pub remote_password: String,
    /// Remote control: two-step verification secret for authenticator apps (base32, empty = off).
    pub remote_totp: String,
    /// Show this PC's CPU / RAM / GPU bars under its name.
    pub show_usage: bool,
    /// Height of the message box in Command mode (points), set by dragging its top edge.
    pub cmd_box_height: f32,
    /// Command mode opens in a side panel (dockable / detachable) instead of the bottom box.
    pub cmd_side: bool,
    /// The side command box is detached into its own window.
    pub cmd_detached: bool,
    /// Look for new versions on GitHub.
    pub check_updates: bool,
    /// Remote control also works in administrator windows (an administrator helper, started with
    /// one Windows prompt when the app starts).
    pub remote_admin_input: bool,
    /// The window's ✕ keeps the program running in the notification area (quit from its icon).
    pub close_to_tray: bool,
    /// Tell when a device comes online or goes offline (PC).
    pub presence_alerts: bool,
    /// Remote control: send the screen as video (H.264, graphics card) when the other PC can.
    pub remote_video: bool,
    /// Remote control: send the screen as PyroWave (GPU wavelet video, for fast wired networks) when the other PC can.
    pub remote_pyrowave: bool,
    /// Remote control (viewer): play the other PC's sound, remembered between runs.
    pub remote_audio: bool,
    /// Phone: stay connected this many minutes after the screen turns off (0 = off, -1 = always).
    pub keep_awake_min: i32,
}

/// Delivery state of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Sending,
    Delivered,
    Failed,
    Received,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Sending => "sending",
            Status::Delivered => "delivered",
            Status::Failed => "failed",
            Status::Received => "received",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "sending" => Status::Sending,
            "delivered" => Status::Delivered,
            "failed" => Status::Failed,
            _ => Status::Received,
        }
    }
}

/// A device this PC has seen or talked to.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerRecord {
    pub device_id: String,
    pub name: String,
    pub host: String,
    pub ip: String,
    pub port: u16,
    /// Pinned public key (empty until the first encrypted contact or announcement).
    pub key: Vec<u8>,
    pub verified: bool,
    pub first_seen: i64,
    pub last_seen: i64,
    pub last_activity: i64,
    /// "windows", "android"… (empty = not known yet).
    pub os: String,
    /// Last known MAC address of its LAN adapter ("AA:BB:CC:DD:EE:FF"), for Wake-on-LAN
    /// (empty = never announced).
    pub mac: String,
}

/// One message in a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageRecord {
    pub id: String,
    pub peer_id: String,
    pub outgoing: bool,
    pub kind: MsgKind,
    pub text: String,
    /// File name inside `<history>\images\`.
    pub image_file: Option<String>,
    pub image_w: u32,
    pub image_h: u32,
    pub image_bytes: u64,
    pub status: Status,
    pub error: String,
    pub ts: i64,
    pub reply_to: Option<String>,
    pub reply_snippet: Option<String>,
    pub group_id: Option<String>,
    /// Original name of a sent or received file (kind `File`); stored in `<history>iles<id>`.
    pub file_name: Option<String>,
    /// When the sender last edited the message (ms since epoch; 0 = never edited).
    pub edited_at: i64,
}

/// Settings + history database handle.
pub struct Store {
    cfg: Connection,
    hist: Connection,
    config_dir: Option<PathBuf>,
    history_dir: Option<PathBuf>,
}

/// Default folder for settings: `%APPDATA%\LAN Command Chat`.
pub fn default_config_dir() -> PathBuf {
    if let Some(dirs) = directories::ProjectDirs::from("", "", crate::APP_NAME) {
        // ProjectDirs on Windows appends "\data"; keep the folder name readable.
        dirs.config_dir().parent().map(Path::to_path_buf).unwrap_or_else(|| dirs.config_dir().to_path_buf())
    } else {
        std::env::temp_dir().join(crate::APP_NAME)
    }
}

/// Default history folder: `%APPDATA%\LAN Command Chat\History`.
pub fn default_history_dir() -> PathBuf {
    default_config_dir().join("History")
}

const CFG_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS peers (
    device_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    host TEXT NOT NULL,
    ip TEXT NOT NULL,
    port INTEGER NOT NULL,
    key TEXT NOT NULL,
    verified INTEGER NOT NULL DEFAULT 0,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    last_activity INTEGER NOT NULL DEFAULT 0
);";

const HIST_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    peer_id TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    image_file TEXT,
    image_w INTEGER NOT NULL DEFAULT 0,
    image_h INTEGER NOT NULL DEFAULT 0,
    image_bytes INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    error TEXT NOT NULL DEFAULT '',
    ts INTEGER NOT NULL,
    reply_to TEXT,
    reply_snippet TEXT,
    group_id TEXT,
    file_name TEXT,
    edited_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_messages_peer_ts ON messages(peer_id, ts);
CREATE INDEX IF NOT EXISTS idx_messages_ts ON messages(ts);
CREATE TABLE IF NOT EXISTS pending_deletes (
    peer_id TEXT NOT NULL,
    msg_id TEXT NOT NULL,
    PRIMARY KEY (peer_id, msg_id)
);
CREATE TABLE IF NOT EXISTS pending_edits (
    peer_id TEXT NOT NULL,
    msg_id TEXT NOT NULL,
    PRIMARY KEY (peer_id, msg_id)
);";

impl Store {
    /// Open the settings database in `config_dir`, then the history database in the
    /// history folder stored in settings (or the default one).
    pub fn open(config_dir: &Path) -> Result<Store> {
        std::fs::create_dir_all(config_dir).with_context(|| format!("creating {}", config_dir.display()))?;
        let cfg = Connection::open(config_dir.join("config.db"))?;
        cfg.execute_batch(CFG_SCHEMA)?;
        upgrade_config(&cfg)?;
        let history_dir = cfg
            .query_row("SELECT value FROM settings WHERE key='history_dir'", [], |r| r.get::<_, String>(0))
            .optional()?
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("History"));
        let hist = open_history(&history_dir)?;
        Ok(Store { cfg, hist, config_dir: Some(config_dir.to_path_buf()), history_dir: Some(history_dir) })
    }

    /// A throwaway store kept in memory (demo mode and tests).
    pub fn in_memory() -> Result<Store> {
        let cfg = Connection::open_in_memory()?;
        cfg.execute_batch(CFG_SCHEMA)?;
        upgrade_config(&cfg)?;
        let hist = Connection::open_in_memory()?;
        hist.execute_batch(HIST_SCHEMA)?;
        Ok(Store { cfg, hist, config_dir: None, history_dir: None })
    }

    /// The folder holding `history.db` and `images\` (None in memory).
    pub fn history_dir(&self) -> Option<&Path> {
        self.history_dir.as_deref()
    }

    pub fn config_dir(&self) -> Option<&Path> {
        self.config_dir.as_deref()
    }

    // ---------------------------------------------------------------- settings

    pub fn get(&self, key: &str) -> Option<String> {
        self.cfg
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.cfg.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Settings {
        let default_dir = self
            .config_dir
            .as_ref()
            .map(|d| d.join("History"))
            .unwrap_or_else(default_history_dir);
        Settings {
            display_name: self.get("display_name").unwrap_or_else(crate::computer_name),
            history_dir: self.get("history_dir").map(PathBuf::from).unwrap_or(default_dir),
            launch_at_startup: self.get("launch_at_startup").as_deref() == Some("1"),
            port: self
                .get("port")
                .and_then(|p| p.parse().ok())
                .unwrap_or(crate::DEFAULT_MESSAGE_PORT),
            theme: ThemeChoice::parse(self.get("theme").as_deref().unwrap_or("system")),
            do_not_disturb: self.get("dnd").as_deref() == Some("1"),
            notifications: self.get("notifications").as_deref() != Some("0"),
            home_enabled: self.get("home_enabled").as_deref() == Some("1"),
            home_url: self.get("home_url").unwrap_or_default(),
            home_token: self.get("home_token").unwrap_or_default(),
            home_language: self.get("home_language").unwrap_or_default(),
            remote_allowed: self.get("remote_allowed").as_deref() != Some("0"),
            remote_password: self.get("remote_password").unwrap_or_default(),
            remote_totp: self.get("remote_totp").unwrap_or_default(),
            show_usage: self.get("show_usage").as_deref() != Some("0"),
            cmd_box_height: self.get("cmd_box_height").and_then(|v| v.parse().ok()).unwrap_or(160.0),
            cmd_side: self.get("cmd_side").as_deref() == Some("1"),
            cmd_detached: self.get("cmd_detached").as_deref() == Some("1"),
            check_updates: self.get("check_updates").as_deref() != Some("0"),
            remote_admin_input: self.get("remote_admin_input").as_deref() == Some("1"),
            close_to_tray: self.get("close_to_tray").as_deref() != Some("0"),
            presence_alerts: self.get("presence_alerts").as_deref() != Some("0"),
            remote_video: self.get("remote_video").as_deref() != Some("0"),
            remote_pyrowave: self.get("remote_pyrowave").as_deref() != Some("0"),
            remote_audio: self.get("remote_audio").as_deref() != Some("0"),
            keep_awake_min: self.get("keep_awake_min").and_then(|v| v.parse().ok()).unwrap_or(0),
        }
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        self.set("display_name", &s.display_name)?;
        self.set("history_dir", &s.history_dir.to_string_lossy())?;
        self.set("launch_at_startup", if s.launch_at_startup { "1" } else { "0" })?;
        self.set("port", &s.port.to_string())?;
        self.set("theme", s.theme.as_str())?;
        self.set("dnd", if s.do_not_disturb { "1" } else { "0" })?;
        self.set("notifications", if s.notifications { "1" } else { "0" })?;
        self.set("home_enabled", if s.home_enabled { "1" } else { "0" })?;
        self.set("home_url", s.home_url.trim())?;
        self.set("home_token", s.home_token.trim())?;
        self.set("home_language", s.home_language.trim())?;
        self.set("remote_allowed", if s.remote_allowed { "1" } else { "0" })?;
        self.set("remote_password", &s.remote_password)?;
        self.set("remote_totp", &s.remote_totp)?;
        self.set("show_usage", if s.show_usage { "1" } else { "0" })?;
        self.set("cmd_box_height", &format!("{:.0}", s.cmd_box_height))?;
        self.set("cmd_side", if s.cmd_side { "1" } else { "0" })?;
        self.set("cmd_detached", if s.cmd_detached { "1" } else { "0" })?;
        self.set("check_updates", if s.check_updates { "1" } else { "0" })?;
        self.set("remote_admin_input", if s.remote_admin_input { "1" } else { "0" })?;
        self.set("close_to_tray", if s.close_to_tray { "1" } else { "0" })?;
        self.set("presence_alerts", if s.presence_alerts { "1" } else { "0" })?;
        self.set("remote_video", if s.remote_video { "1" } else { "0" })?;
        self.set("remote_pyrowave", if s.remote_pyrowave { "1" } else { "0" })?;
        self.set("remote_audio", if s.remote_audio { "1" } else { "0" })?;
        self.set("keep_awake_min", &s.keep_awake_min.to_string())?;
        Ok(())
    }

    /// Load this PC's identity, creating it the first time.
    pub fn identity(&self) -> Result<Identity> {
        if let (Some(id), Some(private), Some(public)) =
            (self.get("device_id"), self.get("private_key"), self.get("public_key"))
            && let (Some(private), Some(public)) = (from_hex(&private), from_hex(&public))
        {
            return Ok(Identity { device_id: id, private, public });
        }
        let id = Identity::generate();
        self.set("device_id", &id.device_id)?;
        self.set("private_key", &to_hex(&id.private))?;
        self.set("public_key", &to_hex(&id.public))?;
        Ok(id)
    }

    /// Move history to a new folder: copies the database and images if the new folder
    /// has no history yet, then switches to it.
    pub fn move_history(&mut self, new_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(new_dir)?;
        let new_db = new_dir.join("history.db");
        if let Some(old) = self.history_dir.clone()
            && old != new_dir
            && !new_db.exists()
        {
            // Flush and copy the database safely with VACUUM INTO.
            self.hist
                .execute("VACUUM INTO ?1", [new_db.to_string_lossy().to_string()])
                .context("copying history")?;
            let old_imgs = old.join("images");
            if old_imgs.is_dir() {
                let new_imgs = new_dir.join("images");
                std::fs::create_dir_all(&new_imgs)?;
                for e in std::fs::read_dir(&old_imgs)?.flatten() {
                    let _ = std::fs::copy(e.path(), new_imgs.join(e.file_name()));
                }
            }
            let old_files = old.join("files");
            if old_files.is_dir() {
                let _ = copy_dir_all(&old_files, &new_dir.join("files"));
            }
        }
        self.hist = open_history(new_dir)?;
        self.history_dir = Some(new_dir.to_path_buf());
        self.set("history_dir", &new_dir.to_string_lossy())?;
        Ok(())
    }

    // ------------------------------------------------------------------- peers

    pub fn upsert_peer(&self, p: &PeerRecord) -> Result<()> {
        self.cfg.execute(
            "INSERT INTO peers(device_id,name,host,ip,port,key,verified,first_seen,last_seen,last_activity,os,mac)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(device_id) DO UPDATE SET name=excluded.name, host=excluded.host, ip=excluded.ip,
               port=excluded.port, key=excluded.key, verified=excluded.verified,
               last_seen=MAX(last_seen, excluded.last_seen), last_activity=MAX(last_activity, excluded.last_activity),
               os=CASE WHEN excluded.os <> '' THEN excluded.os ELSE os END,
               mac=CASE WHEN excluded.mac <> '' THEN excluded.mac ELSE mac END",
            params![
                p.device_id,
                p.name,
                p.host,
                p.ip,
                p.port,
                to_hex(&p.key),
                p.verified as i32,
                p.first_seen,
                p.last_seen,
                p.last_activity,
                p.os,
                p.mac
            ],
        )?;
        Ok(())
    }

    pub fn peers(&self) -> Result<Vec<PeerRecord>> {
        let mut st = self.cfg.prepare(
            "SELECT device_id,name,host,ip,port,key,verified,first_seen,last_seen,last_activity,os,mac FROM peers ORDER BY name",
        )?;
        let rows = st.query_map([], |r| {
            Ok(PeerRecord {
                device_id: r.get(0)?,
                name: r.get(1)?,
                host: r.get(2)?,
                ip: r.get(3)?,
                port: r.get::<_, i64>(4)? as u16,
                key: from_hex(&r.get::<_, String>(5)?).unwrap_or_default(),
                verified: r.get::<_, i32>(6)? != 0,
                first_seen: r.get(7)?,
                last_seen: r.get(8)?,
                last_activity: r.get(9)?,
                os: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
                mac: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn forget_peer(&self, device_id: &str) -> Result<()> {
        self.cfg.execute("DELETE FROM peers WHERE device_id=?1", [device_id])?;
        Ok(())
    }

    /// Devices removed from the list by the person (kept out of discovery).
    pub fn hidden_peers(&self) -> std::collections::HashSet<String> {
        self.get("hidden_peers").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    /// Hide or un-hide a device in the list.
    pub fn set_peer_hidden(&self, device_id: &str, hidden: bool) -> Result<()> {
        let mut set = self.hidden_peers();
        let changed = if hidden { set.insert(device_id.to_string()) } else { set.remove(device_id) };
        if changed {
            let mut v: Vec<&String> = set.iter().collect();
            v.sort();
            self.set("hidden_peers", &serde_json::to_string(&v)?)?;
        }
        Ok(())
    }

    /// Remove a device from the list: forget it, keep it hidden from discovery and,
    /// if asked, delete its conversation too.
    pub fn remove_peer(&self, device_id: &str, delete_history: bool) -> Result<()> {
        self.forget_peer(device_id)?;
        self.set_peer_hidden(device_id, true)?;
        if delete_history {
            self.clear_conversation(device_id)?;
            self.hist.execute("DELETE FROM pending_deletes WHERE peer_id=?1", [device_id])?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- messages

    pub fn insert_message(&self, m: &MessageRecord) -> Result<()> {
        self.hist.execute(
            "INSERT OR REPLACE INTO messages(id,peer_id,outgoing,kind,text,image_file,image_w,image_h,image_bytes,status,error,ts,reply_to,reply_snippet,group_id,file_name,edited_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            params![
                m.id,
                m.peer_id,
                m.outgoing as i32,
                m.kind.as_str(),
                m.text,
                m.image_file,
                m.image_w,
                m.image_h,
                m.image_bytes as i64,
                m.status.as_str(),
                m.error,
                m.ts,
                m.reply_to,
                m.reply_snippet,
                m.group_id,
                m.file_name,
                m.edited_at
            ],
        )?;
        Ok(())
    }

    pub fn set_status(&self, id: &str, status: Status, error: &str) -> Result<()> {
        self.hist.execute(
            "UPDATE messages SET status=?2, error=?3 WHERE id=?1",
            params![id, status.as_str(), error],
        )?;
        Ok(())
    }

    /// The latest `limit` messages with a device, oldest first.
    pub fn conversation(&self, peer_id: &str, limit: usize) -> Result<Vec<MessageRecord>> {
        let mut st = self.hist.prepare(&format!(
            "SELECT {MSG_COLS} FROM messages WHERE peer_id=?1 ORDER BY ts DESC, rowid DESC LIMIT ?2"
        ))?;
        let mut v: Vec<MessageRecord> = st
            .query_map(params![peer_id, limit as i64], row_to_message)?
            .filter_map(|r| r.ok())
            .collect();
        v.reverse();
        Ok(v)
    }

    pub fn message(&self, id: &str) -> Option<MessageRecord> {
        self.hist
            .query_row(&format!("SELECT {MSG_COLS} FROM messages WHERE id=?1"), [id], row_to_message)
            .optional()
            .ok()
            .flatten()
    }

    /// How many messages of this conversation are newer than `msg_id` (one more loads it too).
    /// Used to read just the history needed to show a found message.
    pub fn messages_newer_than(&self, peer_id: &str, msg_id: &str) -> Option<usize> {
        self.hist
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE peer_id=?1 AND (ts, rowid) > (SELECT ts, rowid FROM messages WHERE id=?2)",
                params![peer_id, msg_id],
                |r| r.get::<_, i64>(0),
            )
            .ok()
            .map(|n| n as usize)
    }

    /// Case-insensitive search of message text, newest first; optionally in one conversation.
    pub fn search(&self, query: &str, peer_id: Option<&str>, limit: usize) -> Result<Vec<MessageRecord>> {
        search_on(&self.hist, query, peer_id, limit)
    }

    /// The history database file (None in memory).
    pub fn history_file(&self) -> Option<PathBuf> {
        self.history_dir.as_ref().map(|d| d.join("history.db"))
    }

    /// `search` on a second connection opened here, read-only: safe to call from a background
    /// thread while the window keeps its own (writing) connection.
    pub fn search_readonly(path: &Path, query: &str, peer_id: Option<&str>, limit: usize) -> Result<Vec<MessageRecord>> {
        let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        c.busy_timeout(std::time::Duration::from_millis(500))?;
        search_on(&c, query, peer_id, limit)
    }

    /// Unread-independent count, used by tests and the status bar.
    pub fn message_count(&self) -> i64 {
        self.hist.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0)).unwrap_or(0)
    }

    /// Delete a whole conversation (and its images and files).
    pub fn clear_conversation(&self, peer_id: &str) -> Result<()> {
        let files: Vec<String> = {
            let mut st = self
                .hist
                .prepare("SELECT image_file FROM messages WHERE peer_id=?1 AND image_file IS NOT NULL")?;
            st.query_map([peer_id], |r| r.get(0))?.filter_map(|r| r.ok()).collect()
        };
        for f in files {
            if let Some(p) = self.image_path(&f) {
                let _ = std::fs::remove_file(p);
            }
        }
        let with_files: Vec<String> = {
            let mut st = self.hist.prepare("SELECT id FROM messages WHERE peer_id=?1 AND file_name IS NOT NULL")?;
            st.query_map([peer_id], |r| r.get(0))?.filter_map(|r| r.ok()).collect()
        };
        for id in with_files {
            let _ = std::fs::remove_dir_all(self.files_dir(&id));
        }
        self.hist.execute("DELETE FROM messages WHERE peer_id=?1", [peer_id])?;
        Ok(())
    }

    /// Delete one message (and its picture) from the history. When `peer_id` is
    /// given, only a message in that conversation is deleted. Returns whether it existed.
    pub fn delete_message(&self, id: &str, peer_id: Option<&str>) -> Result<bool> {
        let Some(m) = self.message(id) else { return Ok(false) };
        if peer_id.is_some_and(|p| p != m.peer_id) {
            return Ok(false);
        }
        if let Some(f) = &m.image_file {
            if let Some(p) = self.image_path(f) {
                let _ = std::fs::remove_file(p);
            } else {
                MEMORY_IMAGES.with(|mem| mem.borrow_mut().remove(f));
            }
        }
        if m.file_name.is_some() {
            let _ = std::fs::remove_dir_all(self.files_dir(id));
        }
        self.hist.execute("DELETE FROM pending_edits WHERE msg_id=?1", [id])?;
        self.hist.execute("DELETE FROM messages WHERE id=?1", [id])?;
        Ok(true)
    }

    /// Folder holding the files of all messages (`<history>\files`).
    pub fn files_root(&self) -> PathBuf {
        match &self.history_dir {
            Some(d) => d.join("files"),
            None => std::env::temp_dir().join("lan-command-chat-demo-files"),
        }
    }

    /// Where files still arriving are written (same disk as the history, so they can be moved in).
    pub fn incoming_dir(&self) -> PathBuf {
        self.files_root().join(".incoming")
    }

    /// Folder of one message's file.
    pub fn files_dir(&self, msg_id: &str) -> PathBuf {
        let safe: String = msg_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        self.files_root().join(safe)
    }

    /// Full path of a message's stored file.
    pub fn file_path(&self, msg_id: &str, file_name: &str) -> PathBuf {
        self.files_dir(msg_id).join(crate::protocol::sanitize_file_name(file_name))
    }

    /// Take over a file that just arrived (moved, or copied if it's on another disk).
    /// Returns where it is stored and its size.
    pub fn adopt_file(&self, msg_id: &str, file_name: &str, src: &Path) -> Result<(PathBuf, u64)> {
        let dest = self.file_path(msg_id, file_name);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        if std::fs::rename(src, &dest).is_err() {
            std::fs::copy(src, &dest)?;
            let _ = std::fs::remove_file(src);
        }
        let size = std::fs::metadata(&dest)?.len();
        Ok((dest, size))
    }

    /// Keep a copy of a file being sent, so it stays in the history (and can be re-sent).
    pub fn copy_file_in(&self, msg_id: &str, file_name: &str, src: &Path) -> Result<(PathBuf, u64)> {
        let dest = self.file_path(msg_id, file_name);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        let size = std::fs::copy(src, &dest).with_context(|| format!("copying {}", src.display()))?;
        Ok((dest, size))
    }

    /// Remember that the other device still has to delete `msg_id` (it was offline).
    pub fn add_pending_delete(&self, peer_id: &str, msg_id: &str) -> Result<()> {
        self.hist.execute(
            "INSERT OR IGNORE INTO pending_deletes(peer_id,msg_id) VALUES(?1,?2)",
            params![peer_id, msg_id],
        )?;
        Ok(())
    }

    pub fn remove_pending_delete(&self, peer_id: &str, msg_id: &str) -> Result<()> {
        self.hist.execute("DELETE FROM pending_deletes WHERE peer_id=?1 AND msg_id=?2", params![peer_id, msg_id])?;
        Ok(())
    }

    /// Change the text of a message (an edit). With `peer_id`, only a message in that
    /// conversation; with `outgoing`, only a message sent in that direction (the other
    /// device may only edit messages it sent us). Returns whether a message was changed.
    pub fn edit_message(&self, id: &str, peer_id: Option<&str>, outgoing: Option<bool>, text: &str, at: i64) -> Result<bool> {
        let Some(m) = self.message(id) else { return Ok(false) };
        if peer_id.is_some_and(|p| p != m.peer_id) || outgoing.is_some_and(|o| o != m.outgoing) {
            return Ok(false);
        }
        self.hist.execute("UPDATE messages SET text=?2, edited_at=?3 WHERE id=?1", params![id, text, at])?;
        Ok(true)
    }

    /// Remember that the other device still has to receive the edit of `msg_id` (it was offline).
    pub fn add_pending_edit(&self, peer_id: &str, msg_id: &str) -> Result<()> {
        self.hist.execute(
            "INSERT OR IGNORE INTO pending_edits(peer_id,msg_id) VALUES(?1,?2)",
            params![peer_id, msg_id],
        )?;
        Ok(())
    }

    pub fn remove_pending_edit(&self, peer_id: &str, msg_id: &str) -> Result<()> {
        self.hist.execute("DELETE FROM pending_edits WHERE peer_id=?1 AND msg_id=?2", params![peer_id, msg_id])?;
        Ok(())
    }

    /// Edits still to be delivered: (device id, message id). The current text is sent.
    pub fn pending_edits(&self) -> Vec<(String, String)> {
        let Ok(mut st) = self.hist.prepare("SELECT peer_id, msg_id FROM pending_edits") else { return Vec::new() };
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    /// Deletions still to be delivered: (device id, message id).
    pub fn pending_deletes(&self) -> Vec<(String, String)> {
        let Ok(mut st) = self.hist.prepare("SELECT peer_id, msg_id FROM pending_deletes") else { return Vec::new() };
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    /// Save image bytes for a message; returns the stored file name.
    pub fn save_image(&self, msg_id: &str, bytes: &[u8], mime: &str) -> Result<String> {
        let ext = if mime.contains("jpeg") || mime.contains("jpg") { "jpg" } else { "png" };
        let safe: String = msg_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        let name = format!("{safe}.{ext}");
        if let Some(dir) = &self.history_dir {
            let imgs = dir.join("images");
            std::fs::create_dir_all(&imgs)?;
            std::fs::write(imgs.join(&name), bytes)?;
        } else {
            MEMORY_IMAGES.with(|m| m.borrow_mut().insert(name.clone(), bytes.to_vec()));
        }
        Ok(name)
    }

    /// Full path of a stored image (None for the in-memory store).
    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
        self.history_dir.as_ref().map(|d| d.join("images").join(file))
    }

    /// Read a stored image's bytes.
    pub fn read_image(&self, file: &str) -> Option<Vec<u8>> {
        match self.image_path(file) {
            Some(p) => std::fs::read(p).ok(),
            None => MEMORY_IMAGES.with(|m| m.borrow().get(file).cloned()),
        }
    }
}

thread_local! {
    static MEMORY_IMAGES: std::cell::RefCell<std::collections::HashMap<String, Vec<u8>>> = Default::default();
}

const MSG_COLS: &str =
    "id,peer_id,outgoing,kind,text,image_file,image_w,image_h,image_bytes,status,error,ts,reply_to,reply_snippet,group_id,file_name,edited_at";

fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageRecord> {
    Ok(MessageRecord {
        id: r.get(0)?,
        peer_id: r.get(1)?,
        outgoing: r.get::<_, i32>(2)? != 0,
        kind: MsgKind::parse(&r.get::<_, String>(3)?),
        text: r.get(4)?,
        image_file: r.get(5)?,
        image_w: r.get::<_, i64>(6)? as u32,
        image_h: r.get::<_, i64>(7)? as u32,
        image_bytes: r.get::<_, i64>(8)? as u64,
        status: Status::parse(&r.get::<_, String>(9)?),
        error: r.get(10)?,
        ts: r.get(11)?,
        reply_to: r.get(12)?,
        reply_snippet: r.get(13)?,
        group_id: r.get(14)?,
        file_name: r.get(15)?,
        edited_at: r.get(16)?,
    })
}

/// The search query itself, done on whichever connection the caller has.
fn search_on(conn: &Connection, query: &str, peer_id: Option<&str>, limit: usize) -> Result<Vec<MessageRecord>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let pattern = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let sql = format!(
        "SELECT {MSG_COLS} FROM messages WHERE (text LIKE ?1 ESCAPE '\\' OR IFNULL(file_name,'') LIKE ?1 ESCAPE '\\') AND (?2 IS NULL OR peer_id=?2) ORDER BY ts DESC LIMIT ?3"
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st
        .query_map(params![pattern, peer_id, limit as i64], row_to_message)?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// Bring an older settings database up to date (new columns are added, nothing is lost).
fn upgrade_config(c: &Connection) -> Result<()> {
    let has_os: bool = c.prepare("SELECT 1 FROM pragma_table_info('peers') WHERE name='os'")?.exists([])?;
    if !has_os {
        c.execute_batch("ALTER TABLE peers ADD COLUMN os TEXT NOT NULL DEFAULT '';")?;
    }
    let has_mac: bool = c.prepare("SELECT 1 FROM pragma_table_info('peers') WHERE name='mac'")?.exists([])?;
    if !has_mac {
        c.execute_batch("ALTER TABLE peers ADD COLUMN mac TEXT NOT NULL DEFAULT '';")?;
    }
    Ok(())
}

/// Bring an older history database up to date (new columns are added, nothing is lost).
fn upgrade_history(c: &Connection) -> Result<()> {
    let has_file_name: bool = c
        .prepare("SELECT 1 FROM pragma_table_info('messages') WHERE name='file_name'")?
        .exists([])?;
    if !has_file_name {
        c.execute_batch("ALTER TABLE messages ADD COLUMN file_name TEXT;")?;
    }
    let has_edited: bool = c
        .prepare("SELECT 1 FROM pragma_table_info('messages') WHERE name='edited_at'")?
        .exists([])?;
    if !has_edited {
        c.execute_batch("ALTER TABLE messages ADD COLUMN edited_at INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}

/// Copy a folder and everything inside it.
fn copy_dir_all(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir_all(&p, &to.join(e.file_name()))?;
        } else {
            std::fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

fn open_history(dir: &Path) -> Result<Connection> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let c = Connection::open(dir.join("history.db"))?;
    c.execute_batch("PRAGMA journal_mode=WAL;")?;
    c.execute_batch(HIST_SCHEMA)?;
    upgrade_history(&c)?;
    Ok(c)
}
