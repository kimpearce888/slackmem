//! Canonical Slack payload types (PSD 6.1 shared layer, tasks.json
//! `P2-02`).
//!
//! Shapes mirror the Slack Web API responses the backfill subfeature
//! consumes (`fixtures/slack/*.json`) and the real-time events the
//! realtime subfeature receives (`websocket_events.ndjson`). Every field
//! tolerates absence (`#[serde(default)]`) so a malformed payload degrades
//! to empty fields instead of failing a whole page.

use serde::{Deserialize, Serialize};

/// One Slack message (`conversations.history` item or realtime
/// `message`/`message_changed` payload).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SlackMessage {
    /// Always `"message"` in history payloads.
    #[serde(default)]
    pub r#type: String,
    /// Channel-scoped message id `"1760440500.000200"` — together with
    /// `(workspace_id, channel_id)` the idempotent upsert key (PSD 6.1).
    #[serde(default)]
    pub ts: String,
    /// Sender user id (`U…`); absent for some bot/APP payloads.
    #[serde(default)]
    pub user: Option<String>,
    /// Raw message text (normalization happens at chunking time).
    #[serde(default)]
    pub text: String,
    /// Parent message ts when this is a thread reply.
    #[serde(default)]
    pub thread_ts: Option<String>,
    /// Number of replies when this message starts a thread.
    #[serde(default)]
    pub reply_count: Option<u64>,
    /// Attachment reactions (kept raw; `replace_reactions` persists them).
    #[serde(default)]
    pub reactions: Vec<SlackReaction>,
    /// Realtime edit payload (`message_changed` nests `message`).
    #[serde(default)]
    pub edited: Option<EditStamp>,
    /// Block Kit layout JSON (raw); the normalizer extracts plain text.
    #[serde(default)]
    pub blocks: Option<String>,
    /// True when the realtime `message_deleted` event tombstones this row.
    #[serde(default)]
    pub is_deleted: bool,
    /// Channel id (`C…`) when the source record carries one (QA finding:
    /// the desktop-cache importer used to lump every message under a
    /// placeholder channel because this field did not exist).
    #[serde(default)]
    pub channel: Option<String>,
}

/// `edited` stamp (`{"user": "U…", "ts": "…"}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditStamp {
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub ts: Option<String>,
}

/// One reaction aggregate (`{"name", "users", "count"}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SlackReaction {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub users: Vec<String>,
    #[serde(default)]
    pub count: u64,
}

/// A workspace member (`users.list` item).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SlackUser {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub real_name: Option<String>,
    #[serde(default)]
    pub is_bot: bool,
    #[serde(default)]
    pub deleted: bool,
}

/// A conversation (`conversations.list` item).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SlackChannel {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_private: bool,
    #[serde(default)]
    pub is_archived: bool,
    #[serde(default)]
    pub is_member: bool,
    /// Slack ships `purpose` as an object (`{"value", "creator", …}`);
    /// kept raw — see [`purpose_value`].
    #[serde(default)]
    pub purpose: Option<serde_json::Value>,
}

impl SlackChannel {
    /// The human-readable purpose text (`purpose.value`), tolerating both
    /// the object and plain-string shapes.
    pub fn purpose_value(&self) -> Option<String> {
        match &self.purpose {
            Some(serde_json::Value::Object(map)) => map
                .get("value")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            Some(serde_json::Value::String(text)) => Some(text.clone()),
            _ => None,
        }
    }
}

/// `conversations.history` envelope (`{"ok", "messages", "has_more", …}`).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct HistoryPage {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub messages: Vec<SlackMessage>,
    #[serde(default)]
    pub has_more: bool,
    /// `response_metadata.next_cursor` for pagination checkpoints.
    #[serde(default)]
    pub response_metadata: Option<ResponseMetadata>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResponseMetadata {
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// `users.list` envelope.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct UsersPage {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub members: Vec<SlackUser>,
    /// `response_metadata.next_cursor` for pagination.
    #[serde(default)]
    pub response_metadata: Option<ResponseMetadata>,
}

/// `conversations.list` envelope.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ChannelsPage {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub channels: Vec<SlackChannel>,
    /// `response_metadata.next_cursor` for pagination.
    #[serde(default)]
    pub response_metadata: Option<ResponseMetadata>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/slack")
            .join(name);
        std::fs::read_to_string(path).expect("fixture readable")
    }

    #[test]
    fn history_page_fixture_parses_messages_and_reactions() {
        let page: HistoryPage =
            serde_json::from_str(&fixture("conversations_history_eng_platform.json"))
                .expect("parse");
        assert!(page.ok);
        assert_eq!(page.messages.len(), 6);
        let reacted = page
            .messages
            .iter()
            .find(|message| !message.reactions.is_empty())
            .expect("fixture has reactions");
        assert_eq!(reacted.reactions[0].name, "white_check_mark");
        assert_eq!(reacted.reactions[0].users.len(), 2);
        assert!(page.messages.iter().any(|m| m.thread_ts.is_some()));
    }

    #[test]
    fn users_and_channels_fixtures_parse() {
        let users: UsersPage =
            serde_json::from_str(&fixture("users_list.json")).expect("parse");
        assert!(users.ok);
        let alex = users
            .members
            .iter()
            .find(|member| member.id == "U01ALEX01")
            .expect("alex in fixture");
        assert_eq!(alex.name, "alex.rivera");
        assert_eq!(alex.real_name.as_deref(), Some("Alex Rivera"));
        assert!(!alex.is_bot);

        let channels: ChannelsPage =
            serde_json::from_str(&fixture("conversations_list.json")).expect("parse");
        assert!(channels.ok);
        let platform = channels
            .channels
            .iter()
            .find(|channel| channel.id == "C01PLAT01")
            .expect("eng-platform in fixture");
        assert_eq!(platform.name, "eng-platform");
        assert!(!platform.is_private);
        // Slack's purpose arrives as an object; the accessor digs the text.
        assert_eq!(
            platform.purpose_value().as_deref(),
            platform.purpose.as_ref().and_then(|value| value.get("value")).and_then(serde_json::Value::as_str),
            "purpose_value mirrors purpose.value"
        );
    }

    #[test]
    fn malformed_payloads_degrade_to_defaults() {
        let message: SlackMessage = serde_json::from_str("{}").expect("empty message");
        assert!(message.ts.is_empty());
        assert!(message.reactions.is_empty());
        let page: HistoryPage = serde_json::from_str("{\"ok\":true}").expect("empty page");
        assert!(page.messages.is_empty());
    }
}
