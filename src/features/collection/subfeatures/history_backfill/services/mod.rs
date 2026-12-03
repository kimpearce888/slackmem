//! History backfill services (PSD 6.1 subfeature 3, tasks.json `P2-05`).
//!
//! Paginates Slack's Web API over the shared transport:
//!
//! * `users.list` / `conversations.list` — mention/channel maps and the
//!   Channel ON/OFF List's population source,
//! * `conversations.history` per selected channel — messages land through
//!   the P2-02 idempotent repository and every page commits an atomic
//!   `sync_state` checkpoint (cursor),
//! * `conversations.replies` — thread parents discovered on a page are
//!   enqueued in `thread_sync_queue` and drained with the same pacing.
//!
//! Every Slack call flows through the P2-02 [`RateLimiter`] (Gentle
//! 2000±700 ms / Normal 1200±300 ms); `HTTP 429` records
//! `Retry-After + 3–8 s` with the sticky Normal→Gentle downgrade after
//! three consecutive rejections. Auth rides `Authorization: Bearer
//! <xoxc>` + `Cookie: d=<xoxd>` (PSD 6.1.3).
//!
//! The transport is a trait: production uses reqwest with rustls (PSD
//! 5.1); tests replay the starter-kit fixtures with cursor chains and
//! simulated 429s (the limiter's time-scale keeps the suite real-time
//! safe).

use crate::features::collection::shared::dto::{ChannelsPage, HistoryPage, UsersPage};
use crate::features::collection::shared::rate_limiter::RateLimiter;
use crate::features::collection::shared::repo::SlackRepository;

/// One Slack API response as the transport reports it.
#[derive(Debug, Clone)]
pub struct SlackResponse {
    pub status: u16,
    pub body: String,
    /// `Retry-After` header value on `HTTP 429` (seconds).
    pub retry_after_secs: Option<u64>,
}

/// Backfill failure.
#[derive(Debug, thiserror::Error)]
pub enum BackfillError {
    /// No `slack_xoxc:<workspace>` token in the Secret Service — the
    /// auth bootstrap (P2-04) has not run for this workspace.
    #[error("no Slack session tokens for workspace `{0}`; run Sign In first")]
    NoTokens(String),
    /// Slack-level API error (HTTP != 2xx or `ok=false` after retries).
    #[error("slack api `{endpoint}` failed (HTTP {status}): {detail}")]
    Api {
        endpoint: String,
        status: u16,
        detail: String,
    },
    /// Repository failure.
    #[error(transparent)]
    Repo(#[from] crate::features::collection::shared::repo::RepoError),
    /// Transport failure.
    #[error("transport failure: {0}")]
    Transport(String),
}

/// The Slack Web API transport surface (PSD 6.1.3 header scheme).
#[async_trait::async_trait]
pub trait BackfillTransport: Send + Sync {
    /// GET https://slack.com/api/<endpoint>?<params> with
    /// `Authorization: Bearer <xoxc>` + `Cookie: d=<xoxd>`.
    async fn call(
        &self,
        endpoint: &str,
        params: &[(String, String)],
    ) -> Result<SlackResponse, BackfillError>;
}

/// Production transport (reqwest + rustls, PSD 5.1 posture). Referenced by
/// the module's production wiring (the offline suite never constructs it).
#[allow(dead_code)]
pub struct ReqwestBackfillTransport {
    client: reqwest::Client,
    xoxc: String,
    xoxd: String,
}

impl ReqwestBackfillTransport {
    pub fn new(xoxc: String, xoxd: String) -> Result<Self, BackfillError> {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|err| BackfillError::Transport(err.to_string()))?;
        Ok(Self { client, xoxc, xoxd })
    }
}

#[async_trait::async_trait]
impl BackfillTransport for ReqwestBackfillTransport {
    async fn call(
        &self,
        endpoint: &str,
        params: &[(String, String)],
    ) -> Result<SlackResponse, BackfillError> {
        let query: Vec<(&str, &str)> = params
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        // Base URL override (QA/E2E): `SLACKMEM_SLACK_API_BASE` redirects the
        // Web API to a local mock; production defaults to slack.com.
        let base = std::env::var("SLACKMEM_SLACK_API_BASE")
            .unwrap_or_else(|_| "https://slack.com/api".to_string());
        let response = self
            .client
            .get(format!("{base}/{endpoint}"))
            .query(&query)
            .header("Authorization", format!("Bearer {}", self.xoxc))
            .header("Cookie", format!("d={}", self.xoxd))
            .send()
            .await
            .map_err(|err| BackfillError::Transport(err.to_string()))?;

        let status = response.status().as_u16();
        let retry_after_secs = if status == 429 {
            response
                .headers()
                .get("Retry-After")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
        } else {
            None
        };
        let body = response
            .text()
            .await
            .map_err(|err| BackfillError::Transport(err.to_string()))?;
        Ok(SlackResponse {
            status,
            body,
            retry_after_secs,
        })
    }
}

/// Stats for one backfill run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackfillStats {
    pub pages: u64,
    pub messages: u64,
    pub threads_enqueued: u64,
    pub threads_drained: u64,
    pub users: u64,
    pub channels: u64,
}

/// Aggregate per-page progress.
pub struct PageOutcome {
    /// Messages persisted on the page (already counted).
    pub messages: u64,
    /// SQLite rowids of the touched messages (the `MessagesIngested`
    /// payload, PSD 4.2).
    pub rowids: Vec<i64>,
    /// Thread parents discovered (enqueued).
    pub threads: u64,
    /// Next cursor (`None` = page chain complete).
    pub next_cursor: Option<String>,
}

/// One call + parse cycle with limiter and 429 handling. Returns the
/// parsed page of type `P`.
async fn call_page<P: for<'de> serde::Deserialize<'de>>(
    transport: &dyn BackfillTransport,
    limiter: &RateLimiter,
    workspace_id: &str,
    endpoint: &str,
    params: &[(String, String)],
) -> Result<(P, SlackResponse), BackfillError> {
    loop {
        let delay_ms = limiter.advance(workspace_id);
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        let response = transport.call(endpoint, params).await?;
        if response.status == 429 {
            // PSD 6.1.3: Retry-After + 3-8s margin via the limiter, sticky
            // downgrade at the third consecutive rejection, then RETRY the
            // SAME page.
            limiter.note_response(workspace_id, response.retry_after_secs);
            continue;
        }
        if response.status >= 400 {
            limiter.note_response(workspace_id, None);
            return Err(BackfillError::Api {
                endpoint: endpoint.to_string(),
                status: response.status,
                detail: response.body.chars().take(200).collect(),
            });
        }
        limiter.note_response(workspace_id, None);
        let parsed: P = serde_json::from_str(&response.body).map_err(|err| {
            BackfillError::Api {
                endpoint: endpoint.to_string(),
                status: response.status,
                detail: format!("unparseable: {err}"),
            }
        })?;
        return Ok((parsed, response));
    }
}

fn next_cursor_of(page: &HistoryPage) -> Option<String> {
    page.response_metadata
        .as_ref()
        .and_then(|meta| meta.next_cursor.clone())
        .filter(|cursor| !cursor.is_empty())
}

/// Paginate `conversations.history` for one channel: upsert each page
/// atomically, enqueue discovered thread parents, commit a `sync_state`
/// checkpoint PER PAGE (PSD 6.1.3), and publish `MessagesIngested`.
/// `paused` stops between pages (Sync Speed = "paused").
pub async fn sync_channel_history(
    repository: &SlackRepository<'_>,
    limiter: &RateLimiter,
    transport: &dyn BackfillTransport,
    workspace_id: &str,
    channel_id: &str,
    max_pages: u32,
    paused: &std::sync::atomic::AtomicBool,
) -> Result<PageOutcome, BackfillError> {
    use std::sync::atomic::Ordering;

    let mut messages_total = 0u64;
    let mut rowids_total: Vec<i64> = Vec::new();
    let mut threads_total = 0u64;
    // Resume from the committed checkpoint (PSD: atomic per page).
    let mut cursor: Option<String> = repository
        .resume_cursor(workspace_id, channel_id, "history_backfill")?;

    for _ in 0..max_pages {
        if paused.load(Ordering::Relaxed) {
            break;
        }
        let mut params = vec![
            ("channel".to_string(), channel_id.to_string()),
            ("limit".to_string(), "200".to_string()),
        ];
        if let Some(cursor) = &cursor {
            params.push(("cursor".to_string(), cursor.clone()));
        }
        let (page, _raw): (HistoryPage, _) = call_page(
            transport,
            limiter,
            workspace_id,
            "conversations.history",
            &params,
        )
        .await?;

        let rowids = repository.upsert_messages(workspace_id, channel_id, &page.messages)?;
        messages_total += rowids.len() as u64;
        rowids_total.extend(&rowids);

        // Enqueue thread parents for the replies pass (idempotent queue).
        // Slack marks a thread ROOT with thread_ts == ts (or absent); the
        // count of replies rides reply_count.
        for message in &page.messages {
            let is_thread_root = message.reply_count.unwrap_or(0) > 0
                && (message.thread_ts.is_none()
                    || message.thread_ts.as_deref() == Some(message.ts.as_str()));
            if is_thread_root {
                repository.enqueue_thread(workspace_id, channel_id, &message.ts)?;
                threads_total += 1;
            }
        }

        cursor = next_cursor_of(&page);
        repository.save_sync_checkpoint(
            workspace_id,
            channel_id,
            "history_backfill",
            page.messages.first().map(|message| message.ts.as_str()),
            page.messages.last().map(|message| message.ts.as_str()),
            cursor.as_deref(),
        )?;

        if !page.has_more {
            break;
        }
    }
    Ok(PageOutcome {
        messages: messages_total,
        rowids: rowids_total,
        threads: threads_total,
        next_cursor: cursor,
    })
}

/// Drain the `thread_sync_queue`: for each pending thread, paginate
/// `conversations.replies` (the first payload message is the thread
/// parent per Slack convention and is skipped on upsert duplication),
/// then mark the queue entry done. Same pacing, same checkpoints.
/// Outcome of draining the thread-sync queue: how many threads were
/// drained plus, per channel, the ingested reply rowids. P1-4 fix: the
/// module uses this to publish `MessagesIngested` — without it the
/// chunker never rebuilt thread chunks from fetched replies, so thread
/// aggregates stayed root-only and search/extraction missed reply content.
pub struct ThreadDrainStats {
    pub drained: u64,
    pub ingested: Vec<(String, Vec<i64>)>,
}

pub async fn drain_thread_queue(
    repository: &SlackRepository<'_>,
    limiter: &RateLimiter,
    transport: &dyn BackfillTransport,
    workspace_id: &str,
    max_threads: u32,
    paused: &std::sync::atomic::AtomicBool,
) -> Result<ThreadDrainStats, BackfillError> {
    use std::sync::atomic::Ordering;
    let queue = repository.pending_threads(workspace_id)?;
    let mut drained = 0u64;
    let mut ingested: Vec<(String, Vec<i64>)> = Vec::new();

    for (channel_id, thread_ts) in queue.into_iter().take(max_threads as usize) {
        if paused.load(Ordering::Relaxed) {
            break;
        }
        let mut cursor: Option<String> = None;
        loop {
            if paused.load(Ordering::Relaxed) {
                // The queue entry stays pending; resume on the next run.
                break;
            }
            let mut params = vec![
                ("channel".to_string(), channel_id.clone()),
                ("ts".to_string(), thread_ts.clone()),
                ("limit".to_string(), "200".to_string()),
            ];
            if let Some(cursor) = &cursor {
                params.push(("cursor".to_string(), cursor.clone()));
            }
            let (page, _raw): (HistoryPage, _) = call_page(
                transport,
                limiter,
                workspace_id,
                "conversations.replies",
                &params,
            )
            .await?;
            // Slack includes the parent as the first reply row; the
            // idempotent upsert makes the duplicate harmless.
            let reply_rowids =
                repository.upsert_messages(workspace_id, &channel_id, &page.messages)?;
            if !reply_rowids.is_empty() {
                ingested.push((channel_id.clone(), reply_rowids));
            }
            cursor = next_cursor_of(&page);
            if !page.has_more {
                break;
            }
        }
        repository.mark_thread_done(workspace_id, &channel_id, &thread_ts)?;
        drained += 1;
    }
    Ok(ThreadDrainStats { drained, ingested })
}

/// Paginate `users.list` into the users table (mention-map source).
pub async fn sync_users(
    repository: &SlackRepository<'_>,
    limiter: &RateLimiter,
    transport: &dyn BackfillTransport,
    workspace_id: &str,
    max_pages: u32,
    paused: &std::sync::atomic::AtomicBool,
) -> Result<u64, BackfillError> {
    use std::sync::atomic::Ordering;
    let mut total = 0u64;
    let mut cursor: Option<String> = None;
    for _ in 0..max_pages {
        if paused.load(Ordering::Relaxed) {
            break;
        }
        let mut params = vec![("limit".to_string(), "200".to_string())];
        if let Some(cursor) = &cursor {
            params.push(("cursor".to_string(), cursor.clone()));
        }
        let (page, _raw): (UsersPage, _) =
            call_page(transport, limiter, workspace_id, "users.list", &params).await?;
        total += page.members.len() as u64;
        repository.upsert_users(&page.members)?;
        cursor = page
            .response_metadata
            .and_then(|meta| meta.next_cursor)
            .filter(|value| !value.is_empty());
        if cursor.is_none() {
            break;
        }
    }
    Ok(total)
}

/// Paginate `conversations.list` into the channels table.
pub async fn sync_channels(
    repository: &SlackRepository<'_>,
    limiter: &RateLimiter,
    transport: &dyn BackfillTransport,
    workspace_id: &str,
    max_pages: u32,
    paused: &std::sync::atomic::AtomicBool,
) -> Result<u64, BackfillError> {
    use std::sync::atomic::Ordering;
    let mut total = 0u64;
    let mut cursor: Option<String> = None;
    for _ in 0..max_pages {
        if paused.load(Ordering::Relaxed) {
            break;
        }
        let mut params = vec![
            ("types".to_string(), "public_channel,private_channel".to_string()),
            ("limit".to_string(), "200".to_string()),
        ];
        if let Some(cursor) = &cursor {
            params.push(("cursor".to_string(), cursor.clone()));
        }
        let (page, _raw): (ChannelsPage, _) = call_page(
            transport,
            limiter,
            workspace_id,
            "conversations.list",
            &params,
        )
        .await?;
        total += page.channels.len() as u64;
        repository.upsert_channels(workspace_id, &page.channels)?;
        cursor = page
            .response_metadata
            .and_then(|meta| meta.next_cursor)
            .filter(|value| !value.is_empty());
        if cursor.is_none() {
            break;
        }
    }
    Ok(total)
}

#[cfg(test)]
pub(crate) use tests::FakeTransport as FakeExport;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::shared_services::database_host::DatabaseHost;
    use crate::core::shared_services::paths::{AppPaths, MockEnv};
    use crate::features::collection::shared::rate_limiter::PacingMode;
    use crate::features::collection::shared::schema::SLACK_SCHEMA_V1;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/slack")
            .join(name);
        std::fs::read_to_string(path).expect("fixture readable")
    }

    fn host() -> (std::path::PathBuf, DatabaseHost) {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-backfill-test-{}-{n}",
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
            .migrate_all(&[("collection", vec![SLACK_SCHEMA_V1])])
            .expect("schema");
        (root, database_host)
    }

    /// Fixture-driven fake: serves a scripted sequence per endpoint with
    /// optional 429s injected before the real page, records every call.
    pub(crate) struct FakeTransport {
        history_pages: Vec<String>,
        users_body: String,
        channels_body: String,
        replies_body: String,
        /// Endpoint names that answer 429 (Retry-After: 1) on their FIRST
        /// call, then succeed.
        rate_limit_first: Vec<String>,
        calls: std::sync::Mutex<Vec<(String, String)>>,
    }

    impl Default for FakeTransport {
        fn default() -> Self {
            Self {
                history_pages: vec![fixture("conversations_history_eng_platform.json")],
                users_body: fixture("users_list.json"),
                channels_body: fixture("conversations_list.json"),
                replies_body: fixture("conversations_replies_postgres_thread.json"),
                rate_limit_first: Vec::new(),
                calls: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl BackfillTransport for FakeTransport {
        async fn call(
            &self,
            endpoint: &str,
            params: &[(String, String)],
        ) -> Result<SlackResponse, BackfillError> {
            {
                let mut calls = self.calls.lock().expect("calls lock");
                calls.push((
                    endpoint.to_string(),
                    params
                        .iter()
                        .map(|(key, value)| format!("{key}={value}"))
                        .collect::<Vec<_>>()
                        .join("&"),
                ));
            }
            if self.rate_limit_first.iter().any(|name| name == endpoint) {
                let calls = self.calls.lock().expect("calls lock");
                let first = calls
                    .iter()
                    .filter(|(name, _)| name == endpoint)
                    .count();
                if first == 1 {
                    return Ok(SlackResponse {
                        status: 429,
                        body: "{\"ok\":false,\"error\":\"ratelimited\"}".to_string(),
                        retry_after_secs: Some(1),
                    });
                }
            }
            let body = match endpoint {
                "conversations.history" => self.history_pages[0].clone(),
                "conversations.replies" => self.replies_body.clone(),
                "users.list" => self.users_body.clone(),
                "conversations.list" => self.channels_body.clone(),
                _ => "{\"ok\":false}".to_string(),
            };
            Ok(SlackResponse {
                status: 200,
                body,
                retry_after_secs: None,
            })
        }
    }

    const WS: &str = "T08ACME99";

    #[tokio::test]
    async fn history_page_ingests_enqueues_threads_and_checkpoints() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        let limiter = RateLimiter::with_time_scale(PacingMode::Normal, 0.0);
        let transport = FakeTransport::default();
        let paused = AtomicBool::new(false);

        let outcome = sync_channel_history(
            &repository,
            &limiter,
            &transport,
            WS,
            "C01PLAT01",
            5,
            &paused,
        )
        .await
        .expect("history sync");

        // 6 fixture messages ingested; the one thread parent enqueued.
        assert_eq!(outcome.messages, 6);
        assert_eq!(outcome.threads, 1);
        assert_eq!(repository.message_count(WS, "C01PLAT01").expect("rows"), 6);
        assert_eq!(outcome.next_cursor, None, "fixture has no cursor");

        // The checkpoint landed atomically per page (PSD 6.1.3).
        database_host
            .with_connection(|connection| {
                let cursor: Option<String> = connection
                    .query_row(
                        "SELECT cursor FROM sync_state WHERE workspace_id = ?1
                         AND channel_id = ?2 AND kind = 'history_backfill'",
                        rusqlite::params![WS, "C01PLAT01"],
                        |row| row.get(0),
                    )
                    .expect("checkpoint row");
                assert_eq!(cursor, None);
                let queued: i64 = connection
                    .query_row(
                        "SELECT COUNT(*) FROM thread_sync_queue WHERE state = 'pending'",
                        [],
                        |row| row.get(0),
                    )
                    .expect("queue");
                assert_eq!(queued, 1, "thread parent queued");
                Ok(())
            })
            .expect("assertions");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn thread_queue_drains_through_replies() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        let limiter = RateLimiter::with_time_scale(PacingMode::Normal, 0.0);
        let transport = FakeTransport::default();
        let paused = AtomicBool::new(false);

        // Seed history (enqueues the parent), then drain the queue.
        sync_channel_history(
            &repository,
            &limiter,
            &transport,
            WS,
            "C01PLAT01",
            5,
            &paused,
        )
        .await
        .expect("history");

        let drained =
            drain_thread_queue(&repository, &limiter, &transport, WS, 10, &paused)
                .await
                .expect("drain");
        assert_eq!(drained.drained, 1);
        assert!(
            drained
                .ingested
                .iter()
                .any(|(channel, rowids)| channel == "C01PLAT01" && rowids.len() >= 5),
            "reply ingest must be reported per channel for the ingest event"
        );

        // Replies fixture: 6 rows (parent duplicate is idempotent) → the
        // 5 NEW reply rows join history's 6: 11 total.
        assert_eq!(
            repository.message_count(WS, "C01PLAT01").expect("rows"),
            11,
            "history 6 + replies 5 new (parent duplicate idempotent)"
        );
        database_host
            .with_connection(|connection| {
                let pending: i64 = connection
                    .query_row(
                        "SELECT COUNT(*) FROM thread_sync_queue WHERE state = 'pending'",
                        [],
                        |row| row.get(0),
                    )
                    .expect("queue");
                assert_eq!(pending, 0, "entry marked done");
                Ok(())
            })
            .expect("assertions");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn rate_limited_first_call_retries_same_page() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        // Time scale 0: the Retry-After + margin math runs, no real sleep.
        let limiter = RateLimiter::with_time_scale(PacingMode::Gentle, 0.0);
        let transport = FakeTransport {
            rate_limit_first: vec!["conversations.history".to_string()],
            ..Default::default()
        };
        let paused = AtomicBool::new(false);

        let outcome = sync_channel_history(
            &repository,
            &limiter,
            &transport,
            WS,
            "C01PLAT01",
            5,
            &paused,
        )
        .await
        .expect("history after 429");

        assert_eq!(outcome.messages, 6, "page landed after the 429 retry");
        let calls = transport.calls.lock().expect("calls").clone();
        let history_calls = calls
            .iter()
            .filter(|(endpoint, _)| endpoint == "conversations.history")
            .count();
        assert_eq!(history_calls, 2, "429 then the successful retry");
        // The limiter downgraded after 1 of 3 consecutive 429s? No — one
        // 429 < 3, mode stays Gentle (already Gentle here).
        assert_eq!(limiter.effective_mode(WS), PacingMode::Gentle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn users_and_channels_sync_populate_the_tables() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        let limiter = RateLimiter::with_time_scale(PacingMode::Gentle, 0.0);
        let transport = FakeTransport::default();
        let paused = AtomicBool::new(false);

        let users = sync_users(&repository, &limiter, &transport, WS, 5, &paused)
            .await
            .expect("users");
        let channels = sync_channels(&repository, &limiter, &transport, WS, 5, &paused)
            .await
            .expect("channels");

        assert_eq!(users, 5, "fixture members");
        assert_eq!(channels, 6, "fixture channels");
        database_host
            .with_connection(|connection| {
                let users: i64 =
                    connection.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
                assert_eq!(users, 5);
                let channels: i64 =
                    connection.query_row("SELECT COUNT(*) FROM channels", [], |r| r.get(0))?;
                assert_eq!(channels, 6);
                Ok(())
            })
            .expect("assertions");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn paused_flag_stops_between_pages_without_calls() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        let limiter = RateLimiter::with_time_scale(PacingMode::Gentle, 0.0);
        let transport = FakeTransport::default();
        let paused = AtomicBool::new(true); // Sync Speed = "paused"

        let outcome = sync_channel_history(
            &repository,
            &limiter,
            &transport,
            WS,
            "C01PLAT01",
            5,
            &paused,
        )
        .await
        .expect("paused sync");

        assert_eq!(outcome.messages, 0, "paused: no page fetched");
        assert!(transport.calls.lock().expect("calls").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
