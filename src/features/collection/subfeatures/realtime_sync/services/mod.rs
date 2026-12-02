//! Realtime sync services (PSD 6.1 subfeature 4, tasks.json `P2-06`).
//!
//! Handles the Slack real-time edge's live events and turns them into
//! database mutations + `CollectionEvent` publications (PSD 4.2):
//!
//! * `message` — upsert (thread replies included),
//! * `message_changed` — the nested payload carries the edited message:
//!   upsert in place + `MessageMutated { is_deleted: false }`,
//! * `message_deleted` — tombstone via `deleted_ts` +
//!   `MessageMutated { is_deleted: true }`,
//! * `reaction_added` / `reaction_removed` — idempotent row add/remove,
//! * `error { code: 1, msg: "invalid_auth" }` — session revocation:
//!   the supervisor PAUSES sync and fires a desktop notification
//!   (ashpd in production; the [`Notifier`] trait keeps it testable).
//!
//! Reconnect policy (PSD 6.1.4): a single persistent WebSocket with a
//! 30 s ping and 2 s → 60 s exponential reconnect backoff
//! ([`BackoffController`]). The raw event source is the [`WsSource`]
//! trait — production wraps `tokio-tungstenite`; tests replay
//! `fixtures/slack/websocket_events.ndjson` line by line, so the entire
//! handler surface is verified offline.

use serde::Deserialize;

use crate::core::communication::{AppEvent, CollectionEvent};
use crate::features::collection::shared::dto::SlackMessage;
use crate::features::collection::shared::repo::{RepoError, SlackRepository};

/// Parsed real-time event (fixture: `websocket_events.ndjson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsEvent {
    /// Session established (`{"type":"hello"}`).
    Hello,
    /// Live message (thread replies carry `thread_ts`).
    Message(SlackMessage, String),
    /// Edit: the nested payload is the post-edit message.
    MessageChanged(SlackMessage, String),
    /// Tombstone: `deleted_ts` names the removed message.
    MessageDeleted(String, String),
    ReactionAdded {
        channel: String,
        message_ts: String,
        user: String,
        name: String,
    },
    ReactionRemoved {
        channel: String,
        message_ts: String,
        user: String,
        name: String,
    },
    /// Session revoked (`error.code == 1, msg == "invalid_auth"`).
    InvalidAuth,
    /// Anything else (bot subtypes, presence, app events…): ignored.
    Other,
}

#[derive(Deserialize)]
struct RawEnvelope {
    #[serde(default)]
    r#type: String,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    error: Option<RawError>,
}

#[derive(Deserialize)]
struct RawError {
    #[serde(default)]
    code: Option<i64>,
    #[serde(default)]
    msg: Option<String>,
}

#[derive(Deserialize)]
struct RawReactionItem {
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    ts: Option<String>,
}

#[derive(Deserialize)]
struct RawReaction {
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    reaction: Option<String>,
    #[serde(default)]
    item: Option<RawReactionItem>,
}

/// Parse one raw WebSocket frame (a JSON object) into a [`WsEvent`].
/// Malformed frames degrade to [`WsEvent::Other`] — the stream never
/// dies on a bad line.
pub fn parse_event(raw: &str) -> WsEvent {
    let Ok(envelope) = serde_json::from_str::<RawEnvelope>(raw) else {
        return WsEvent::Other;
    };
    if envelope.r#type == "hello" {
        return WsEvent::Hello;
    }
    if envelope.r#type == "error"
        && envelope.error.as_ref().is_some_and(|error| {
            error.code == Some(1) && error.msg.as_deref() == Some("invalid_auth")
        })
    {
        return WsEvent::InvalidAuth;
    }
    if envelope.r#type == "reaction_added" || envelope.r#type == "reaction_removed" {
        let reaction: RawReaction = match serde_json::from_str(raw) {
            Ok(reaction) => reaction,
            Err(_) => return WsEvent::Other,
        };
        let (Some(item), Some(user), Some(name)) = (
            reaction.item,
            reaction.user,
            reaction.reaction,
        ) else {
            return WsEvent::Other;
        };
        let (Some(channel), Some(message_ts)) = (item.channel, item.ts) else {
            return WsEvent::Other;
        };
        return if envelope.r#type == "reaction_added" {
            WsEvent::ReactionAdded {
                channel,
                message_ts,
                user,
                name,
            }
        } else {
            WsEvent::ReactionRemoved {
                channel,
                message_ts,
                user,
                name,
            }
        };
    }
    if envelope.r#type == "message" {
        let Some(channel) = envelope.channel.clone() else {
            return WsEvent::Other;
        };
        match envelope.subtype.as_deref() {
            Some("message_changed") => {
                // The nested `message` carries the post-edit state.
                #[derive(Deserialize)]
                struct Changed {
                    #[serde(default)]
                    message: Option<SlackMessage>,
                }
                let Ok(changed) = serde_json::from_str::<Changed>(raw) else {
                    return WsEvent::Other;
                };
                return match changed.message {
                    Some(message) => WsEvent::MessageChanged(message, channel),
                    None => WsEvent::Other,
                };
            }
            Some("message_deleted") => {
                #[derive(Deserialize)]
                struct Deleted {
                    #[serde(default)]
                    deleted_ts: Option<String>,
                }
                let Ok(deleted) = serde_json::from_str::<Deleted>(raw) else {
                    return WsEvent::Other;
                };
                return match deleted.deleted_ts {
                    Some(deleted_ts) => WsEvent::MessageDeleted(deleted_ts, channel),
                    None => WsEvent::Other,
                };
            }
            _ => {
                if let Ok(message) = serde_json::from_str::<SlackMessage>(raw) {
                    if !message.ts.is_empty() {
                        return WsEvent::Message(message, channel);
                    }
                }
                return WsEvent::Other;
            }
        }
    }
    WsEvent::Other
}

/// What one handled event produced (assertion surface for tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandledEvent {
    Hello,
    Upserted { channel: String, ts: String },
    Edited { channel: String, ts: String },
    Tombstoned { channel: String, ts: String },
    ReactionAdded { count: u64 },
    ReactionRemoved { count: u64 },
    SessionRevoked,
    Ignored,
}

/// Failure of one handler step; the supervisor keeps the session alive —
/// a failed write is logged and the stream continues (Slack redelivers
/// nothing, but the next backfill reconciles).
#[derive(Debug, thiserror::Error)]
pub enum RealtimeError {
    #[error("repository failure: {0}")]
    Repo(#[from] RepoError),
    #[error("workspace id missing")]
    NoWorkspace,
}

/// Desktop notification surface (PSD 6.1.4: invalid_auth pauses sync and
/// fires an ashpd desktop notification). The production impl uses ashpd's
/// Notification proxy; tests collect into a Vec.
#[async_trait::async_trait]
pub trait Notifier: Send + Sync {
    async fn notify(&self, title: &str, body: &str);
}

/// Collecting fake for tests.
#[derive(Default)]
pub struct CollectingNotifier {
    pub notifications: std::sync::Mutex<Vec<(String, String)>>,
}

#[async_trait::async_trait]
impl Notifier for CollectingNotifier {
    async fn notify(&self, title: &str, body: &str) {
        self.notifications
            .lock()
            .expect("notifications lock")
            .push((title.to_string(), body.to_string()));
    }
}

/// Dispatch one parsed event: database mutation + `CollectionEvent`
/// publication + revocation signal. `paused` is flipped ON for
/// `invalid_auth` (PSD 6.1.4) — the supervisor and the backfill both
/// honor it.
pub async fn handle_event(
    workspace_id: &str,
    repository: &SlackRepository<'_>,
    events: &crate::core::communication::EventBus,
    notifier: &dyn Notifier,
    paused: &std::sync::atomic::AtomicBool,
    raw: &str,
) -> Result<HandledEvent, RealtimeError> {
    match parse_event(raw) {
        WsEvent::Hello => Ok(HandledEvent::Hello),
        WsEvent::Message(message, channel) => {
            let ts = message.ts.clone();
            let rowids = repository.upsert_messages(workspace_id, &channel, &[message])?;
            events.publish(AppEvent::from(CollectionEvent::MessagesIngested {
                channel_id: channel.clone(),
                message_ids: rowids,
            }));
            Ok(HandledEvent::Upserted { channel, ts })
        }
        WsEvent::MessageChanged(message, channel) => {
            let ts = message.ts.clone();
            repository.upsert_messages(workspace_id, &channel, &[message])?;
            let rowid = repository.message_rowid(workspace_id, &channel, &ts)?;
            events.publish(AppEvent::from(CollectionEvent::MessageMutated {
                message_id: rowid.unwrap_or(0),
                is_deleted: false,
            }));
            Ok(HandledEvent::Edited { channel, ts })
        }
        WsEvent::MessageDeleted(deleted_ts, channel) => {
            let rowid = repository.message_rowid(workspace_id, &channel, &deleted_ts)?;
            repository.tombstone_message(workspace_id, &channel, &deleted_ts)?;
            events.publish(AppEvent::from(CollectionEvent::MessageMutated {
                message_id: rowid.unwrap_or(0),
                is_deleted: true,
            }));
            Ok(HandledEvent::Tombstoned {
                channel,
                ts: deleted_ts,
            })
        }
        WsEvent::ReactionAdded {
            channel,
            message_ts,
            user,
            name,
        } => {
            repository.add_reaction(workspace_id, &channel, &message_ts, &name, &user)?;
            let count = repository.reaction_count(workspace_id, &channel, &message_ts)?;
            Ok(HandledEvent::ReactionAdded { count })
        }
        WsEvent::ReactionRemoved {
            channel,
            message_ts,
            user,
            name,
        } => {
            repository.remove_reaction(workspace_id, &channel, &message_ts, &name, &user)?;
            let count = repository.reaction_count(workspace_id, &channel, &message_ts)?;
            Ok(HandledEvent::ReactionRemoved { count })
        }
        WsEvent::InvalidAuth => {
            // PSD 6.1.4: pause sync + desktop notification.
            paused.store(true, std::sync::atomic::Ordering::Relaxed);
            notifier
                .notify(
                    "SlackMem: Slack session revoked",
                    "Real-time sync paused. Sign in again via \
                     Settings → Slack Sync → Sign In / Re-Authenticate.",
                )
                .await;
            Ok(HandledEvent::SessionRevoked)
        }
        WsEvent::Other => Ok(HandledEvent::Ignored),
    }
}

// ---------------------------------------------------------------------------
// Reconnect backoff + event source
// ---------------------------------------------------------------------------

/// PSD 6.1.4: the persistent WebSocket pings every 30 s.
pub const WS_PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// PSD 6.1.4 reconnect backoff: 2 s doubling to a 60 s cap.
#[derive(Debug)]
pub struct BackoffController {
    attempt: u32,
}

impl Default for BackoffController {
    fn default() -> Self {
        Self::new()
    }
}

impl BackoffController {
    pub fn new() -> Self {
        Self { attempt: 0 }
    }

    /// Delay before the NEXT reconnect attempt (ms): 2s, 4s, 8s, 16s, 32s,
    /// 60s, 60s… Reset to 2 s after a healthy `hello`.
    pub fn next_delay_ms(&mut self) -> u64 {
        self.attempt += 1;
        // 2^1 .. 2^5 seconds (2,4,8,16,32), then pinned at the 60 s cap.
        let seconds = 2u64
            .saturating_pow(self.attempt.min(6))
            .min(60);
        seconds * 1000
    }

    /// A successful session resets the ladder.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Raw event source: the supervisor reads frames until the stream ends.
/// Production wraps a `tokio-tungstenite` WebSocketStream (30 s ping kept
/// alive by the supervisor); tests replay the fixture lines.
#[async_trait::async_trait]
pub trait WsSource: Send {
    /// Next raw event JSON; `None` = stream ended (reconnect).
    async fn next_event(&mut self) -> Option<String>;
}

/// Production source: a live `tokio-tungstenite` WebSocket connection to
/// the Slack real-time edge (QA: `SLACKMEM_SLACK_WS_BASE` points at a
/// local mock). Pings are answered inline so the supervisor loop stays a
/// pure event reader.
pub struct TungsteniteSource {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
}

impl TungsteniteSource {
    /// Open the socket. `url` is a full `ws(s)://…` endpoint.
    pub async fn connect(url: &str) -> Result<Self, String> {
        let (socket, _response) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|err| format!("websocket connect failed: {err}"))?;
        Ok(Self { socket })
    }
}

#[async_trait::async_trait]
impl WsSource for TungsteniteSource {
    async fn next_event(&mut self) -> Option<String> {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        while let Some(frame) = self.socket.next().await {
            match frame {
                Ok(Message::Text(text)) => return Some(text.to_string()),
                Ok(Message::Ping(payload)) => {
                    // Keep the 30 s ping contract without leaving the
                    // supervisor's read loop.
                    let _ = self.socket.send(Message::Pong(payload)).await;
                }
                Ok(_) => continue,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "websocket read failed; stream ended (reconnect)"
                    );
                    return None;
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::communication::EventBus;
    use crate::core::shared_services::database_host::DatabaseHost;
    use crate::core::shared_services::paths::{AppPaths, MockEnv};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn fixture_lines() -> Vec<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/slack/websocket_events.ndjson");
        std::fs::read_to_string(path)
            .expect("fixture readable")
            .lines()
            .map(str::to_string)
            .filter(|line| !line.trim().is_empty())
            .collect()
    }

    fn host() -> (std::path::PathBuf, DatabaseHost) {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-realtime-test-{}-{n}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let paths = AppPaths::resolve_from(&env).expect("paths");
        paths.ensure_created().expect("dirs");
        let database_host =
            DatabaseHost::open(&paths.database_path, &"ab".repeat(32)).expect("open");
        database_host
            .migrate_all(&[(
                "collection",
                vec![crate::features::collection::shared::schema::SLACK_SCHEMA_V1],
            )])
            .expect("schema");
        (root, database_host)
    }

    const WS: &str = "T08ACME99";

    #[test]
    fn fixture_events_parse_into_expected_variants() {
        let lines = fixture_lines();
        assert_eq!(lines.len(), 7);
        assert!(matches!(parse_event(&lines[0]), WsEvent::Hello));

        let second = parse_event(&lines[1]);
        match second {
            WsEvent::Message(message, channel) => {
                assert_eq!(channel, "C01PLAT01");
                assert_eq!(message.ts, "1760784000.000600");
                assert_eq!(message.thread_ts.as_deref(), Some("1760438400.000100"));
            }
            other => panic!("live thread reply: {other:?}"),
        }

        let third = parse_event(&lines[2]);
        match third {
            WsEvent::MessageChanged(message, _) => {
                assert_eq!(message.ts, "1760784000.000600");
                assert!(message.edited.is_some(), "edit stamp present");
                assert!(message.text.contains("and soak-test checklist"));
            }
            other => panic!("edit payload: {other:?}"),
        }

        let fourth = parse_event(&lines[3]);
        assert!(matches!(
            fourth,
            WsEvent::ReactionAdded { user, name, .. }
                if user == "U02SARAH2" && name == "white_check_mark"
        ));

        let fifth = parse_event(&lines[4]);
        assert!(matches!(fifth, WsEvent::ReactionRemoved { .. }));

        let sixth = parse_event(&lines[5]);
        match sixth {
            WsEvent::MessageDeleted(ts, _) => assert_eq!(ts, "1760452800.000250"),
            other => panic!("tombstone: {other:?}"),
        }

        let seventh = parse_event(&lines[6]);
        assert!(matches!(seventh, WsEvent::InvalidAuth));
    }

    #[test]
    fn malformed_frames_degrade_to_other() {
        assert!(matches!(parse_event("not json"), WsEvent::Other));
        assert!(matches!(parse_event("[]"), WsEvent::Other));
        assert!(matches!(parse_event("{\"type\":\"presence_change\"}"), WsEvent::Other));
    }

    #[tokio::test]
    async fn full_fixture_stream_drives_the_database_and_bus() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        let events = EventBus::default();
        let notifier = CollectingNotifier::default();
        let paused = std::sync::atomic::AtomicBool::new(false);
        let mut bus_rx = events.subscribe();

        // Seed the thread parent so reactions target a real row (the
        // reaction rows do not require the message row to exist, but a
        // realistic stream has it).
        repository
            .upsert_messages(
                WS,
                "C01PLAT01",
                &[
                    SlackMessage {
                        ts: "1760784000.000600".to_string(),
                        text: "original".to_string(),
                        ..Default::default()
                    },
                    // The tombstone target must exist for the DELETE-style
                    // UPDATE to mark it.
                    SlackMessage {
                        ts: "1760452800.000250".to_string(),
                        text: "later tombstoned".to_string(),
                        ..Default::default()
                    },
                ],
            )
            .expect("seed");

        let mut handled = Vec::new();
        for line in fixture_lines() {
            handled.push(
                handle_event(WS, &repository, &events, &notifier, &paused, &line)
                    .await
                    .expect("handled"),
            );
        }

        // hello, upsert, edit, reaction+, reaction-, tombstone, revocation.
        assert_eq!(handled.len(), 7);
        assert!(matches!(handled[0], HandledEvent::Hello));
        assert!(matches!(handled[1], HandledEvent::Upserted { .. }));
        assert!(matches!(handled[2], HandledEvent::Edited { .. }));
        assert!(matches!(handled[3], HandledEvent::ReactionAdded { count: 1 }));
        assert!(matches!(handled[4], HandledEvent::ReactionRemoved { count: 0 }));
        assert!(matches!(handled[5], HandledEvent::Tombstoned { .. }));
        assert!(matches!(handled[6], HandledEvent::SessionRevoked));

        // The edit landed in the database (text updated in place).
        let edited = repository
            .message_text(WS, "C01PLAT01", "1760784000.000600")
            .expect("read")
            .expect("present");
        assert!(edited.contains("and soak-test checklist"));

        // The tombstone took effect.
        database_host
            .with_connection(|connection| {
                let deleted: i64 = connection
                    .query_row(
                        "SELECT is_deleted FROM messages WHERE ts = '1760452800.000250'",
                        [],
                        |row| row.get(0),
                    )
                    .expect("row");
                assert_eq!(deleted, 1, "message_deleted tombstones the row");
                Ok(())
            })
            .expect("assertions");

        // PSD 6.1.4: invalid_auth paused sync and notified.
        assert!(paused.load(Ordering::Relaxed), "sync paused on revocation");
        let notifications = notifier.notifications.lock().expect("lock").clone();
        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].0.contains("session revoked"));

        // Two CollectionEvents reached the bus (upsert + edit) before the
        // mutation events, plus tombstone — 3 publications total.
        let mut publications = 0;
        while let Ok(event) = bus_rx.try_recv() {
            if let AppEvent::Collection(_) = event {
                publications += 1;
            }
        }
        assert_eq!(publications, 3, "upsert + edit + tombstone");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backoff_ladder_matches_the_psd() {
        let mut backoff = BackoffController::new();
        assert_eq!(backoff.next_delay_ms(), 2000);
        assert_eq!(backoff.next_delay_ms(), 4000);
        assert_eq!(backoff.next_delay_ms(), 8000);
        assert_eq!(backoff.next_delay_ms(), 16000);
        assert_eq!(backoff.next_delay_ms(), 32000);
        assert_eq!(backoff.next_delay_ms(), 60000, "cap at 60s");
        assert_eq!(backoff.next_delay_ms(), 60000, "stays capped");
        backoff.reset();
        assert_eq!(backoff.next_delay_ms(), 2000, "hello resets the ladder");
    }
}
