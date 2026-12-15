//! "Build Server is online" / "… went offline" (PC only).
//!
//! Every pass compares each device's online state with the last one told to the person. Coming
//! online is told at once; going offline only after it lasted a few seconds, so a missed
//! announcement or two isn't news. Nothing is told in the first seconds after starting (everyone
//! "comes online" then). Inside the app it's a small note; with the window in the background or in
//! the notification area it's a desktop notification (if notifications are on and not Do Not
//! Disturb). Several changes at once (for example this PC's own network dropping) become one note.

use super::*;

/// Going offline is told once it lasted this long.
const OFFLINE_GRACE: Duration = Duration::from_secs(5);
/// Right after starting, devices just appear: nothing is told.
const SETTLE: Duration = Duration::from_secs(15);

/// What changed for this device since it was last told (Some(true) = came online, Some(false) =
/// went offline). `settle` = still starting: only take note.
pub(super) fn presence_news(p: &mut Peer, settle: bool) -> Option<bool> {
    let now = p.online();
    if settle {
        p.told_online = Some(now);
        p.presence_change = None;
        return None;
    }
    let told = *p.told_online.get_or_insert(now);
    if now == told {
        p.presence_change = None;
        return None;
    }
    let since = *p.presence_change.get_or_insert_with(Instant::now);
    if now || since.elapsed() >= OFFLINE_GRACE {
        p.told_online = Some(now);
        p.presence_change = None;
        return Some(now);
    }
    None
}

impl App {
    /// Tell the person when devices come online or go offline.
    pub(super) fn watch_presence(&mut self, ctx: &egui::Context) {
        if self.mobile || self.opts.demo {
            return;
        }
        let settle = self.started.elapsed() < SETTLE;
        let mut online = Vec::new();
        let mut offline = Vec::new();
        for p in &mut self.peers {
            if homebot::is_bot(&p.rec.device_id) {
                continue;
            }
            match presence_news(p, settle) {
                Some(true) => online.push((p.rec.device_id.clone(), p.name().to_string())),
                Some(false) => offline.push((p.rec.device_id.clone(), p.name().to_string())),
                None => {}
            }
        }
        if !self.settings.presence_alerts || (online.is_empty() && offline.is_empty()) {
            return;
        }
        let in_front = Self::window_focused(ctx) && !self.in_tray;
        for (names, is_online) in [(online, true), (offline, false)] {
            if names.is_empty() {
                continue;
            }
            let peer = if let [(id, _)] = names.as_slice() { Some(id.clone()) } else { None };
            let names: Vec<String> = names.into_iter().map(|(_, n)| n).collect();
            let (title, body) = match names.as_slice() {
                [one] => (one.clone(), if is_online { "is online".to_string() } else { "went offline".to_string() }),
                many => (
                    format!("{} devices {}", many.len(), if is_online { "are online" } else { "went offline" }),
                    many.join(", "),
                ),
            };
            if in_front {
                // Green for "online", the neutral colour for "offline".
                let text = if names.len() == 1 { format!("{title} {body}") } else { format!("{title}: {body}") };
                self.toast(text, if is_online { ToastKind::Ok } else { ToastKind::Info });
            } else if self.settings.notifications && !self.settings.do_not_disturb {
                self.notify(ctx, &title, &body, peer.as_deref());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lancc::store::PeerRecord;

    fn peer() -> Peer {
        Peer::new(PeerRecord {
            device_id: "d".into(),
            name: "Build Server".into(),
            host: "BUILD".into(),
            ip: "192.168.1.40".into(),
            port: 1,
            key: Vec::new(),
            verified: false,
            first_seen: 0,
            last_seen: 0,
            last_activity: 0,
            os: String::new(),
            mac: String::new(),
        })
    }

    #[test]
    fn online_is_told_at_once_offline_after_a_short_wait_and_nothing_while_starting() {
        let mut p = peer();
        // Starting: it appears, nothing is told.
        p.seen = Some(Instant::now());
        assert_eq!(presence_news(&mut p, true), None);
        assert_eq!(presence_news(&mut p, false), None, "already known as online");
        // It goes away: not at once…
        p.seen = None;
        assert_eq!(presence_news(&mut p, false), None);
        // …a quick return isn't news either.
        p.seen = Some(Instant::now());
        assert_eq!(presence_news(&mut p, false), None);
        // Gone for longer than the grace time: told.
        p.seen = None;
        assert_eq!(presence_news(&mut p, false), None);
        p.presence_change = Some(Instant::now() - OFFLINE_GRACE - Duration::from_millis(10));
        assert_eq!(presence_news(&mut p, false), Some(false));
        assert_eq!(presence_news(&mut p, false), None, "told once");
        // Back: told at once.
        p.seen = Some(Instant::now());
        assert_eq!(presence_news(&mut p, false), Some(true));
    }
}
