//! "🏠 Home": a chat with the local home bot. Typed commands go to Home Assistant on the
//! LAN (see `lancc::homebot`) and its answers come back as messages. History is kept
//! like any other conversation, on this device only.

use super::*;
use crate::ui::theme::bold_family;
use egui::{CornerRadius, RichText, vec2};
use lancc::homebot::{self, BotError, BotReply, HomeBotConfig, ReplyKind};
use lancc::protocol::MsgKind;
use lancc::store::Status;

/// Device id of the home bot's conversation.
pub(crate) const HOME_BOT: &str = "home-bot";

pub(crate) fn is_bot(id: &str) -> bool {
    id == HOME_BOT
}

impl App {
    pub(super) fn home_cfg(&self) -> HomeBotConfig {
        HomeBotConfig {
            url: self.settings.home_url.clone(),
            token: self.settings.home_token.clone(),
            language: self.settings.home_language.clone(),
        }
    }

    /// Show the "🏠 Home" entry in the list when the bot is turned on (and hide it otherwise).
    pub(super) fn sync_bot_peer(&mut self) {
        let on = self.settings.home_enabled && !self.settings.home_url.trim().is_empty();
        self.peers.retain(|p| !is_bot(&p.rec.device_id));
        if !on {
            if self.active.as_deref().is_some_and(is_bot) {
                self.active = None;
            }
            return;
        }
        let addr = homebot::parse_url(&self.settings.home_url)
            .map(|t| format!("{}:{}", t.host, t.port))
            .unwrap_or_else(|_| self.settings.home_url.clone());
        let last = self.store.conversation(HOME_BOT, 1).ok().and_then(|v| v.last().map(|m| m.ts)).unwrap_or(0);
        let mut p = Peer::new(PeerRecord {
            device_id: HOME_BOT.into(),
            name: "🏠 Home".into(),
            host: "Home Assistant".into(),
            ip: addr,
            port: 0,
            key: Vec::new(),
            verified: false,
            first_seen: 0,
            last_seen: lancc::now_ms(),
            last_activity: last,
            os: "bot".into(),
            mac: String::new(),
        });
        p.demo_online = true;
        self.peers.insert(0, p);
    }

    /// Demo mode: a configured bot with a short conversation.
    pub(crate) fn enable_demo_bot(&mut self) {
        self.settings.home_enabled = true;
        self.settings.home_url = "http://192.168.1.10:8123".into();
        self.settings.home_token = "demo".into();
        self.settings.home_language = "en".into();
        let now = lancc::now_ms();
        let lines = [
            (now - 40 * 60_000, true, "Turn on the living room lights"),
            (now - 40 * 60_000 + 900, false, "Turned on the lights"),
            (now - 39 * 60_000, true, "What's the temperature in the bedroom?"),
            (now - 39 * 60_000 + 900, false, "The temperature is 21.5 °C"),
        ];
        for (i, (ts, outgoing, text)) in lines.into_iter().enumerate() {
            let _ = self.store.insert_message(&MessageRecord {
                id: format!("demo-bot-{i}"),
                peer_id: HOME_BOT.into(),
                outgoing,
                kind: MsgKind::Text,
                text: text.into(),
                image_file: None,
                image_w: 0,
                image_h: 0,
                image_bytes: 0,
                status: if outgoing { Status::Delivered } else { Status::Received },
                error: String::new(),
                ts,
                reply_to: None,
                reply_snippet: None,
                group_id: None,
                file_name: None,
                edited_at: 0,
            });
        }
        self.sync_bot_peer();
    }

    /// Send a typed command to the home bot.
    pub(super) fn send_to_bot(&mut self, text: &str) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let now = lancc::now_ms();
        let rec = MessageRecord {
            id: id.clone(),
            peer_id: HOME_BOT.into(),
            outgoing: true,
            kind: MsgKind::Text,
            text: text.clone(),
            image_file: None,
            image_w: 0,
            image_h: 0,
            image_bytes: 0,
            status: Status::Sending,
            error: String::new(),
            ts: now,
            reply_to: None,
            reply_snippet: None,
            group_id: None,
            file_name: None,
            edited_at: 0,
        };
        let _ = self.store.insert_message(&rec);
        self.ensure_conv(HOME_BOT);
        if let Some(c) = self.convs.get_mut(HOME_BOT) {
            c.push(UiMsg::new(rec));
        }
        if let Some(p) = self.peer_mut(HOME_BOT) {
            p.rec.last_activity = now;
        }
        self.ask_bot(id, text);
    }

    fn ask_bot(&mut self, msg_id: String, text: String) {
        let tx = self.bot_tx.clone();
        let ctx = self.egui_ctx.clone();
        self.bot_busy += 1;
        if self.opts.demo {
            let lower = text.to_lowercase();
            let speech = if lower.contains("temperat") {
                "The temperature is 21.5 °C".to_string()
            } else if lower.contains("which") || lower.contains("quali") {
                "Living room light and kitchen light are on".to_string()
            } else {
                "Done".to_string()
            };
            let _ = tx.send((msg_id, Ok(BotReply { kind: ReplyKind::Done, speech, conversation_id: None })));
            return;
        }
        let cfg = self.home_cfg();
        let conv = self.bot_conversation.clone();
        std::thread::spawn(move || {
            let r = homebot::ask(&cfg, &text, conv.as_deref());
            let _ = tx.send((msg_id, r));
            ctx.request_repaint();
        });
    }

    /// Try a failed command again.
    pub(super) fn retry_bot(&mut self, msg_id: &str) {
        let Some(m) = self.find_msg_mut(msg_id) else { return };
        m.rec.status = Status::Sending;
        m.rec.error.clear();
        let text = m.rec.text.clone();
        let _ = self.store.set_status(msg_id, Status::Sending, "");
        self.ask_bot(msg_id.to_string(), text);
    }

    /// Answers that came back from Home Assistant.
    pub(super) fn pump_bot(&mut self, ctx: &egui::Context) {
        let done: Vec<_> = self.bot_rx.try_iter().collect();
        for (msg_id, result) in done {
            self.bot_busy = self.bot_busy.saturating_sub(1);
            match result {
                Ok(reply) => {
                    let _ = self.store.set_status(&msg_id, Status::Delivered, "");
                    if let Some(m) = self.find_msg_mut(&msg_id) {
                        m.rec.status = Status::Delivered;
                    }
                    if reply.conversation_id.is_some() {
                        self.bot_conversation = reply.conversation_id.clone();
                    }
                    let text = if reply.kind == ReplyKind::Error { format!("⚠ {}", reply.speech) } else { reply.speech };
                    self.add_bot_message(ctx, &text);
                }
                Err(e) => self.bot_failed(&msg_id, &e),
            }
        }
        if self.bot_busy > 0 {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn bot_failed(&mut self, msg_id: &str, e: &BotError) {
        let err = e.friendly();
        let _ = self.store.set_status(msg_id, Status::Failed, &err);
        if let Some(m) = self.find_msg_mut(msg_id) {
            m.rec.status = Status::Failed;
            m.rec.error = err;
        }
    }

    fn add_bot_message(&mut self, ctx: &egui::Context, text: &str) {
        let now = lancc::now_ms();
        let rec = MessageRecord {
            id: uuid::Uuid::new_v4().simple().to_string(),
            peer_id: HOME_BOT.into(),
            outgoing: false,
            kind: MsgKind::Text,
            text: text.to_string(),
            image_file: None,
            image_w: 0,
            image_h: 0,
            image_bytes: 0,
            status: Status::Received,
            error: String::new(),
            ts: now,
            reply_to: None,
            reply_snippet: None,
            group_id: None,
            file_name: None,
            edited_at: 0,
        };
        let _ = self.store.insert_message(&rec);
        self.ensure_conv(HOME_BOT);
        if let Some(c) = self.convs.get_mut(HOME_BOT) {
            c.push(UiMsg::new(rec));
        }
        let viewing = Self::window_focused(ctx) && self.active.as_deref() == Some(HOME_BOT) && !self.multi;
        if let Some(p) = self.peer_mut(HOME_BOT) {
            p.rec.last_activity = now;
            if !viewing {
                p.unread += 1;
            }
        }
    }

    /// Quick commands shown above the message box in the Home chat.
    pub(super) fn bot_suggestions(&self) -> [&'static str; 4] {
        let lang = self.settings.home_language.trim().to_ascii_lowercase();
        if lang.starts_with("it") {
            ["Accendi tutte le luci", "Spegni tutte le luci", "Che temperatura c'è?", "Quali luci sono accese?"]
        } else {
            ["Turn on all the lights", "Turn off all the lights", "What's the temperature?", "Which lights are on?"]
        }
    }

    /// Quick-command chips (and a "thinking" note while Home Assistant answers).
    pub(super) fn draw_bot_bar(&self, ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.label(RichText::new("Quick:").size(12.5).color(pal.muted));
            let h = if self.mobile { 34.0 } else { 26.0 };
            for s in self.bot_suggestions() {
                if ui
                    .add(
                        egui::Button::new(RichText::new(s).size(if self.mobile { 14.0 } else { 12.5 }).color(pal.accent))
                            .fill(pal.accent_soft)
                            .corner_radius(CornerRadius::same(14))
                            .min_size(vec2(0.0, h)),
                    )
                    .clicked()
                {
                    actions.push(Action::BotSay(s.to_string()));
                }
            }
        });
    }

    /// Intro shown in an empty Home chat.
    pub(super) fn draw_bot_intro(&self, ui: &mut Ui, pal: &Palette) {
        ui.vertical_centered(|ui| {
            ui.add_space(30.0);
            ui.label(RichText::new("🏠 Your home, by writing").family(bold_family()).size(17.0));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Write what you want — \"turn on the kitchen light\", \"is the garage door closed?\" — and Home Assistant on your network does it and answers. Nothing leaves your network.")
                        .color(pal.muted),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Alexa and Google Home can't take typed commands locally, so the bot uses Home Assistant, which controls the same lights, plugs and thermostats.")
                        .size(12.5)
                        .color(pal.muted),
                )
                .wrap(),
            );
        });
    }
}
