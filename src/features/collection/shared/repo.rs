//! Idempotent Slack repository writers (PSD 6.1 shared layer, tasks.json
//! `P2-02`).
//!
//! Every write is an UPSERT keyed by the workspace-natural id:
//!
//! * messages `(workspace_id, channel_id, ts)` — the PSD idempotency key;
//!   re-ingesting the same page never duplicates rows, and re-delivery
//!   overwrites text/reaction state in place,
//! * reactions `(workspace_id, channel_id, message_ts, name, user_id)`,
//! * users by `id`, channels by `(workspace_id, id)`,
//! * `sync_state` checkpoints per `(workspace_id, channel_id, kind)`.
//!
//! All statements run inside the DatabaseHost's guarded connection (P2-01)
//! in transactions where atomicity matters (message page + reactions).

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};

use crate::core::shared_services::database_host::{DatabaseHost, StorageError};
use crate::features::collection::shared::dto::{
    SlackChannel, SlackMessage, SlackReaction, SlackUser,
};

/// Repository-layer failure.
#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    /// SQLite failure surfaced by the DatabaseHost.
    #[error("sqlite failure: {0}")]
    Sql(#[from] StorageError),
}

fn now_unix() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// Build the mention-resolution maps for the normalizer from a fetched
/// user/channel page pair.
pub fn mention_maps(
    users: &[SlackUser],
    channels: &[SlackChannel],
) -> (HashMap<String, String>, HashMap<String, String>) {
    let user_map = users
        .iter()
        .map(|user| (user.id.clone(), user.name.clone()))
        .collect();
    let channel_map = channels
        .iter()
        .map(|channel| (channel.id.clone(), channel.name.clone()))
        .collect();
    (user_map, channel_map)
}

/// Slack persistence facade over the core DatabaseHost.
pub struct SlackRepository<'a> {
    host: &'a DatabaseHost,
}

impl<'a> SlackRepository<'a> {
    pub fn new(host: &'a DatabaseHost) -> Self {
        Self { host }
    }

    /// Upsert a workspace; `team_url` optional.
    pub fn upsert_workspace(
        &self,
        id: &str,
        name: &str,
        team_url: Option<&str>,
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO workspaces (id, name, team_url) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name,
                   team_url = excluded.team_url",
                params![id, name, team_url],
            )?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Upsert a channel page (idempotent per `(workspace_id, id)`).
    pub fn upsert_channels(
        &self,
        workspace_id: &str,
        channels: &[SlackChannel],
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            let transaction = connection.unchecked_transaction()?;
            for channel in channels {
                transaction.execute(
                    "INSERT INTO channels (workspace_id, id, name, is_private,
                        is_archived, is_member, purpose)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(workspace_id, id) DO UPDATE SET
                        name = excluded.name,
                        is_private = excluded.is_private,
                        is_archived = excluded.is_archived,
                        is_member = excluded.is_member,
                        purpose = excluded.purpose",
                    params![
                        workspace_id,
                        channel.id,
                        channel.name,
                        channel.is_private as i64,
                        channel.is_archived as i64,
                        channel.is_member as i64,
                        channel.purpose_value(),
                    ],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Upsert a user page (idempotent per `id`).
    pub fn upsert_users(&self, users: &[SlackUser]) -> Result<(), RepoError> {
        let updated_at = now_unix();
        self.host.with_connection(|connection| {
            let transaction = connection.unchecked_transaction()?;
            for user in users {
                transaction.execute(
                    "INSERT INTO users (id, name, real_name, is_bot, deleted, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name,
                        real_name = excluded.real_name,
                        is_bot = excluded.is_bot,
                        deleted = excluded.deleted,
                        updated_at = excluded.updated_at",
                    params![
                        user.id,
                        user.name,
                        user.real_name,
                        user.is_bot as i64,
                        user.deleted as i64,
                        updated_at,
                    ],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Upsert a history page atomically (messages + reactions). Returns the
    /// SQLite rowids of the touched message rows (the
    /// `CollectionEvent::MessagesIngested` payload, PSD 4.2).
    pub fn upsert_messages(
        &self,
        workspace_id: &str,
        channel_id: &str,
        messages: &[SlackMessage],
    ) -> Result<Vec<i64>, RepoError> {
        let ingested_at = now_unix();
        let touched = self.host.with_connection(|connection| {
            let transaction = connection.unchecked_transaction()?;
            let mut rowids = Vec::with_capacity(messages.len());
            for message in messages {
                let edited = message.edited.is_some() as i64;
                transaction.execute(
                    "INSERT INTO messages (workspace_id, channel_id, ts, user_id,
                        text, thread_ts, reply_count, edited, is_deleted, ingested_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(workspace_id, channel_id, ts) DO UPDATE SET
                        user_id = excluded.user_id,
                        text = excluded.text,
                        thread_ts = excluded.thread_ts,
                        reply_count = excluded.reply_count,
                        edited = excluded.edited,
                        is_deleted = excluded.is_deleted,
                        ingested_at = excluded.ingested_at",
                    params![
                        workspace_id,
                        channel_id,
                        message.ts,
                        message.user,
                        message.text,
                        message.thread_ts,
                        message.reply_count.map(|c| c as i64),
                        edited,
                        message.is_deleted as i64,
                        ingested_at,
                    ],
                )?;
                rowids.push(transaction.last_insert_rowid());
                replace_reactions_in(
                    &transaction,
                    workspace_id,
                    channel_id,
                    &message.ts,
                    &message.reactions,
                )?;
            }
            transaction.commit()?;
            Ok(rowids)
        })?;
        Ok(touched)
    }

    /// Tombstone a message (realtime `message_deleted`); idempotent.
    pub fn tombstone_message(
        &self,
        workspace_id: &str,
        channel_id: &str,
        ts: &str,
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            connection.execute(
                "UPDATE messages SET is_deleted = 1
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND ts = ?3",
                params![workspace_id, channel_id, ts],
            )?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Add one reaction row (realtime `reaction_added`; idempotent —
    /// re-delivery of the same (message, name, user) is a no-op).
    pub fn add_reaction(
        &self,
        workspace_id: &str,
        channel_id: &str,
        message_ts: &str,
        name: &str,
        user_id: &str,
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            connection.execute(
                "INSERT OR IGNORE INTO reactions (workspace_id, channel_id,
                    message_ts, name, user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![workspace_id, channel_id, message_ts, name, user_id],
            )?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Remove one reaction row (realtime `reaction_removed`; idempotent).
    pub fn remove_reaction(
        &self,
        workspace_id: &str,
        channel_id: &str,
        message_ts: &str,
        name: &str,
        user_id: &str,
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            connection.execute(
                "DELETE FROM reactions WHERE workspace_id = ?1 AND channel_id = ?2
                   AND message_ts = ?3 AND name = ?4 AND user_id = ?5",
                params![workspace_id, channel_id, message_ts, name, user_id],
            )?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Replace the reaction set of one message (backfill path).
    pub fn replace_reactions(
        &self,
        workspace_id: &str,
        channel_id: &str,
        message_ts: &str,
        reactions: &[SlackReaction],
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            let transaction = connection.unchecked_transaction()?;
            replace_reactions_in(
                &transaction,
                workspace_id,
                channel_id,
                message_ts,
                reactions,
            )?;
            transaction.commit()?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Atomically commit a sync checkpoint per
    /// `(workspace_id, channel_id, kind)` (PSD 6.1: committed per page).
    pub fn save_sync_checkpoint(
        &self,
        workspace_id: &str,
        channel_id: &str,
        kind: &str,
        oldest_ts: Option<&str>,
        newest_ts: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<(), RepoError> {
        let updated_at = now_unix();
        self.host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO sync_state (workspace_id, channel_id, kind,
                    oldest_ts, newest_ts, cursor, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(workspace_id, channel_id, kind) DO UPDATE SET
                    oldest_ts = excluded.oldest_ts,
                    newest_ts = excluded.newest_ts,
                    cursor = excluded.cursor,
                    updated_at = excluded.updated_at",
                params![workspace_id, channel_id, kind, oldest_ts, newest_ts, cursor, updated_at],
            )?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Read back a message row (idempotency assertions + downstream reads).
    pub fn message_text(
        &self,
        workspace_id: &str,
        channel_id: &str,
        ts: &str,
    ) -> Result<Option<String>, RepoError> {
        self.host.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT text FROM messages
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND ts = ?3",
            )?;
            let mut rows = statement.query(params![workspace_id, channel_id, ts])?;
            if let Some(row) = rows.next()? {
                Ok(Some(row.get(0)?))
            } else {
                Ok(None)
            }
        })
        .map_err(RepoError::Sql)
    }

    /// SQLite rowid of a message row (the `MessageMutated` event payload,
    /// PSD 4.2 contract).
    pub fn message_rowid(
        &self,
        workspace_id: &str,
        channel_id: &str,
        ts: &str,
    ) -> Result<Option<i64>, RepoError> {
        self.host.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT rowid FROM messages
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND ts = ?3",
            )?;
            let mut rows = statement.query(params![workspace_id, channel_id, ts])?;
            if let Some(row) = rows.next()? {
                Ok(Some(row.get(0)?))
            } else {
                Ok(None)
            }
        })
        .map_err(RepoError::Sql)
    }

    /// All discovered channels as `(id, name)` — the Channel ON/OFF list's
    /// population source (PSD 4.3).
    pub fn list_channels(&self) -> Result<Vec<(String, String)>, RepoError> {
        self.host.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id, name FROM channels ORDER BY name",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .map_err(RepoError::Sql)
    }

    /// Count messages for one channel (test/backfill progress helper).
    pub fn message_count(&self, workspace_id: &str, channel_id: &str) -> Result<u64, RepoError> {
        self.host.with_connection(|connection| {
            Ok(connection.query_row(
                "SELECT COUNT(*) FROM messages WHERE workspace_id = ?1 AND channel_id = ?2",
                params![workspace_id, channel_id],
                |row| row.get::<_, i64>(0),
            )? as u64)
        })
        .map_err(RepoError::Sql)
    }

    /// Resume cursor for a channel's checkpoint (PSD 6.1.3: pages resume
    /// where the last committed checkpoint left off).
    pub fn resume_cursor(
        &self,
        workspace_id: &str,
        channel_id: &str,
        kind: &str,
    ) -> Result<Option<String>, RepoError> {
        self.host.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT cursor FROM sync_state
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND kind = ?3",
            )?;
            let mut rows = statement.query(params![workspace_id, channel_id, kind])?;
            if let Some(row) = rows.next()? {
                Ok(row.get(0)?)
            } else {
                Ok(None)
            }
        })
        .map_err(RepoError::Sql)
    }

    /// Enqueue a thread parent for the replies pass (idempotent).
    pub fn enqueue_thread(
        &self,
        workspace_id: &str,
        channel_id: &str,
        thread_ts: &str,
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            connection.execute(
                "INSERT OR IGNORE INTO thread_sync_queue
                    (workspace_id, channel_id, thread_ts, state, attempts)
                 VALUES (?1, ?2, ?3, 'pending', 0)",
                params![workspace_id, channel_id, thread_ts],
            )?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Pending thread queue entries (oldest first).
    /// P1-6: on an app upgrade, drop sync checkpoints once so history and
    /// thread replies are refetched and re-chunked. Historical drains could
    /// fail silently (pre-fix builds fetched replies without publishing the
    /// ingest event) and checkpointed channels would otherwise never resync,
    /// leaving root-only chunks on every existing install. Idempotent within
    /// a version; upserts make the refetch safe.
    pub fn invalidate_sync_checkpoints_if_version_changed(
        &self,
        app_version: &str,
    ) -> Result<bool, RepoError> {
        self.host.with_connection(|connection| {
            connection.execute(
                "CREATE TABLE IF NOT EXISTS app_meta (
                     key TEXT PRIMARY KEY,
                     value TEXT NOT NULL
                 )",
                [],
            )?;
            let previous: Option<String> = connection
                .query_row(
                    "SELECT value FROM app_meta WHERE key = 'sync_app_version'",
                    [],
                    |row| row.get(0),
                )
                .map(Some)
                .or_else(|error| match error {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    other => Err(other),
                })?;
            if previous.as_deref() == Some(app_version) {
                return Ok(false);
            }
            connection.execute("DELETE FROM sync_state", [])?;
            connection.execute(
                "DELETE FROM thread_sync_queue WHERE state = 'done'",
                [],
            )?;
            connection.execute(
                "INSERT INTO app_meta (key, value) VALUES ('sync_app_version', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![app_version],
            )?;
            Ok(true)
        })
        .map_err(RepoError::Sql)
    }

    pub fn pending_threads(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<(String, String)>, RepoError> {
        self.host.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT channel_id, thread_ts FROM thread_sync_queue
                 WHERE workspace_id = ?1 AND state = 'pending'
                 ORDER BY thread_ts",
            )?;
            let rows = statement.query_map(params![workspace_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .map_err(RepoError::Sql)
    }

    /// Mark a queue entry done (idempotent).
    pub fn mark_thread_done(
        &self,
        workspace_id: &str,
        channel_id: &str,
        thread_ts: &str,
    ) -> Result<(), RepoError> {
        self.host.with_connection(|connection| {
            connection.execute(
                "UPDATE thread_sync_queue SET state = 'done'
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND thread_ts = ?3",
                params![workspace_id, channel_id, thread_ts],
            )?;
            Ok(())
        })
        .map_err(RepoError::Sql)
    }

    /// Count reaction rows for one message (test helper).
    pub fn reaction_count(
        &self,
        workspace_id: &str,
        channel_id: &str,
        message_ts: &str,
    ) -> Result<u64, RepoError> {
        self.host.with_connection(|connection| {
            Ok(connection.query_row(
                "SELECT COUNT(*) FROM reactions
                 WHERE workspace_id = ?1 AND channel_id = ?2 AND message_ts = ?3",
                params![workspace_id, channel_id, message_ts],
                |row| row.get::<_, i64>(0),
            )? as u64)
        })
        .map_err(RepoError::Sql)
    }
}

/// Reaction replacement shared by the message-page and standalone paths
/// (runs inside the caller's transaction).
fn replace_reactions_in(
    connection: &Connection,
    workspace_id: &str,
    channel_id: &str,
    message_ts: &str,
    reactions: &[SlackReaction],
) -> rusqlite::Result<()> {
    connection.execute(
        "DELETE FROM reactions WHERE workspace_id = ?1 AND channel_id = ?2 AND message_ts = ?3",
        params![workspace_id, channel_id, message_ts],
    )?;
    for reaction in reactions {
        for user_id in &reaction.users {
            connection.execute(
                "INSERT OR IGNORE INTO reactions (workspace_id, channel_id,
                    message_ts, name, user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![workspace_id, channel_id, message_ts, reaction.name, user_id],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::shared_services::paths::{AppPaths, MockEnv};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn host() -> (std::path::PathBuf, DatabaseHost) {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-repo-test-{}-{n}",
            std::process::id()
        ));
        let home = root.to_str().expect("utf8 root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let paths = AppPaths::resolve_from(&env).expect("paths");
        paths.ensure_created().expect("dirs");
        let database_host =
            DatabaseHost::open(&paths.database_path, &"ab".repeat(32)).expect("open");
        database_host
            .migrate_all(&[("collection", vec![crate::features::collection::shared::schema::SLACK_SCHEMA_V1])])
            .expect("schema");
        (root, database_host)
    }

    fn message(ts: &str, text: &str) -> SlackMessage {
        SlackMessage {
            ts: ts.to_string(),
            text: text.to_string(),
            user: Some("U01ALEX01".to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn message_upsert_is_idempotent_and_overwrites_in_place() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);

        let page = vec![message("1760440500.000200", "first text")];
        let first_rowids = repository.upsert_messages("W1", "C1", &page).expect("1st");
        assert_eq!(first_rowids.len(), 1);
        // Same page AGAIN: still exactly one row (same rowid re-used).
        let second_rowids = repository.upsert_messages("W1", "C1", &page).expect("2nd");
        assert_eq!(second_rowids, first_rowids, "idempotent re-delivery");
        assert_eq!(repository.message_count("W1", "C1").expect("count"), 1);

        // Re-delivery with NEW text overwrites in place (no duplicate row).
        let edited = vec![message("1760440500.000200", "edited text")];
        let third = repository.upsert_messages("W1", "C1", &edited).expect("3rd");
        assert_eq!(third, first_rowids, "overwrite keeps the row");
        assert_eq!(repository.message_count("W1", "C1").expect("count"), 1);
        assert_eq!(
            repository
                .message_text("W1", "C1", "1760440500.000200")
                .expect("read")
                .expect("present"),
            "edited text"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reactions_replace_atomically_and_stay_idempotent() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        repository
            .upsert_messages("W1", "C1", &[message("1760440500.000200", "hi")])
            .expect("seed");

        let reactions = vec![SlackReaction {
            name: "white_check_mark".to_string(),
            users: vec!["U01ALEX01".to_string(), "U03DEVON3".to_string()],
            count: 2,
        }];
        repository
            .replace_reactions("W1", "C1", "1760440500.000200", &reactions)
            .expect("replace");
        assert_eq!(
            repository
                .reaction_count("W1", "C1", "1760440500.000200")
                .expect("rows"),
            2,
            "one row per user"
        );

        // Re-delivery of the SAME reaction set: no growth (INSERT OR IGNORE
        // after delete → deterministic replacement).
        repository
            .replace_reactions("W1", "C1", "1760440500.000200", &reactions)
            .expect("replace again");
        assert_eq!(
            repository
                .reaction_count("W1", "C1", "1760440500.000200")
                .expect("rows"),
            2
        );

        // Reaction REMOVAL: an empty set clears the rows (idempotent).
        repository
            .replace_reactions("W1", "C1", "1760440500.000200", &[])
            .expect("clear");
        assert_eq!(
            repository
                .reaction_count("W1", "C1", "1760440500.000200")
                .expect("rows"),
            0
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn users_and_channels_upsert_idempotently() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);

        repository
            .upsert_users(&[SlackUser {
                id: "U01ALEX01".to_string(),
                name: "alex.rivera".to_string(),
                real_name: Some("Alex Rivera".to_string()),
                is_bot: false,
                deleted: false,
            }])
            .expect("users 1");
        repository
            .upsert_users(&[SlackUser {
                id: "U01ALEX01".to_string(),
                name: "alex.rivera".to_string(),
                real_name: Some("Alexandra Rivera".to_string()),
                is_bot: false,
                deleted: false,
            }])
            .expect("users 2");

        repository
            .upsert_channels(
                "W1",
                &[SlackChannel {
                    id: "C01PLAT01".to_string(),
                    name: "eng-platform".to_string(),
                    is_private: false,
                    is_archived: false,
                    is_member: true,
                    purpose: Some(serde_json::json!({"value": "platform chatter"})),
                }],
            )
            .expect("channels 1");
        repository
            .upsert_channels(
                "W1",
                &[SlackChannel {
                    id: "C01PLAT01".to_string(),
                    name: "eng-platform".to_string(),
                    is_private: false,
                    is_archived: true,
                    is_member: true,
                    purpose: Some(serde_json::json!({"value": "platform chatter"})),
                }],
            )
            .expect("channels 2");

        database_host
            .with_connection(|connection| {
                let users: i64 = connection.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
                assert_eq!(users, 1, "user upsert is idempotent");
                let channels: i64 =
                    connection.query_row("SELECT COUNT(*) FROM channels", [], |r| r.get(0))?;
                assert_eq!(channels, 1, "channel upsert is idempotent");
                let archived: i64 = connection.query_row(
                    "SELECT is_archived FROM channels WHERE id = 'C01PLAT01'",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(archived, 1, "second write overwrote the flag");
                let real_name: String = connection.query_row(
                    "SELECT real_name FROM users WHERE id = 'U01ALEX01'",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(real_name, "Alexandra Rivera");
                Ok(())
            })
            .expect("assertions");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tombstone_and_sync_checkpoints_are_idempotent() {
        let (root, database_host) = host();
        let repository = SlackRepository::new(&database_host);
        repository
            .upsert_messages("W1", "C1", &[message("1760440500.000200", "hi")])
            .expect("seed");

        repository
            .tombstone_message("W1", "C1", "1760440500.000200")
            .expect("tombstone");
        repository
            .tombstone_message("W1", "C1", "1760440500.000200")
            .expect("tombstone again");

        for page in 0..3 {
            repository
                .save_sync_checkpoint(
                    "W1",
                    "C1",
                    "history_backfill",
                    Some("1760440000.000000"),
                    Some("1760440500.000200"),
                    Some(&format!("cursor-{page}")),
                )
                .expect("checkpoint");
        }

        database_host
            .with_connection(|connection| {
                let deleted: i64 = connection.query_row(
                    "SELECT is_deleted FROM messages WHERE ts = '1760440500.000200'",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(deleted, 1);
                let checkpoints: i64 =
                    connection.query_row("SELECT COUNT(*) FROM sync_state", [], |r| r.get(0))?;
                assert_eq!(checkpoints, 1, "checkpoint upserts in place");
                let cursor: String = connection.query_row(
                    "SELECT cursor FROM sync_state WHERE workspace_id = 'W1'",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(cursor, "cursor-2", "latest checkpoint wins");
                Ok(())
            })
            .expect("assertions");
        let _ = std::fs::remove_dir_all(&root);
    }
}
