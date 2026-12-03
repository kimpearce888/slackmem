//! Chunker persistence orchestration (PSD 6.2 shared layer, tasks.json
//! `P3-01`).
//!
//! Reads channel messages through the core DatabaseHost (its OWN SQL —
//! no cross-feature code imports, PSD 8.2/verify.sh), runs the pure
//! Thread-Atomic Chunker, and persists chunks with SHA-256 hash dedup
//! plus the `chunk_messages` invalidation mapping. Edit/delete
//! invalidation: locate the chunks carrying the mutated message ts, purge
//! them, and re-chunk the whole channel (PSD 6.2).

use std::sync::Arc;

use rusqlite::params;
use tracing::info;

use crate::core::module_registry::ModuleError;
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::indexing::shared::chunker::{chunk_channel, content_hash, ChunkKind, MessageRow};

/// The chunker pipeline as a shareable service (PSD 4.1 payload).
#[derive(Clone)]
pub struct ChunkerService {
    host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
}

impl ChunkerService {
    pub fn new(host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>) -> Self {
        Self { host_slot }
    }

    /// Database host accessor (crate-visible so the module can wait for
    /// provisioning before running the P1-5 catch-up).
    pub(crate) fn host(&self) -> Result<Arc<DatabaseHost>, ModuleError> {
        self.host_slot
            .get()
            .cloned()
            .ok_or_else(|| ModuleError::Init("database host unavailable".into()))
    }

    /// Read one channel's messages (resolved usernames/channel names via
    /// LEFT JOINs against the collection-owned tables — READ-only, no code
    /// coupling with the collection feature).
    fn read_messages(
        &self,
        workspace_id: &str,
        channel_id: &str,
    ) -> Result<Vec<MessageRow>, ModuleError> {
        let host = self.host()?;
        host.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT m.ts, m.user_id, m.text, m.thread_ts,
                        COALESCE(u.name, ''), COALESCE(c.name, '')
                 FROM messages m
                 LEFT JOIN users u ON u.id = m.user_id
                 LEFT JOIN channels c
                   ON c.workspace_id = m.workspace_id AND c.id = m.channel_id
                 WHERE m.workspace_id = ?1 AND m.channel_id = ?2
                   AND m.is_deleted = 0
                 ORDER BY m.ts",
            )?;
            let rows = statement.query_map(params![workspace_id, channel_id], |row| {
                Ok(MessageRow {
                    ts: row.get(0)?,
                    user_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    text: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    thread_ts: row.get(3)?,
                    username: row.get(4)?,
                    channel_name: row.get(5)?,
                    channel_id: channel_id.to_string(),
                })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .map_err(|err| ModuleError::Init(err.to_string()))
    }

    /// Chunk + persist one channel: purge stale chunks for the channel,
    /// insert the fresh set (hash-dedup via the unique index), rebuild the
    /// `chunk_messages` mapping, and return the chunk rowids.
    pub fn index_channel(
        &self,
        workspace_id: &str,
        channel_id: &str,
    ) -> Result<Vec<i64>, ModuleError> {
        let host = self.host()?;
        let messages = self.read_messages(workspace_id, channel_id)?;
        let chunks = chunk_channel(&messages, channel_id);
        let indexed_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs().to_string())
            .unwrap_or_else(|_| "0".to_string());

        let rowids = host
            .with_connection(|connection| {
                let transaction = connection.unchecked_transaction()?;
                // Purge the channel's previous chunks + mappings.
                transaction.execute(
                    "DELETE FROM chunk_messages WHERE chunk_id IN
                       (SELECT id FROM chunks WHERE workspace_id = ?1 AND channel_id = ?2)",
                    params![workspace_id, channel_id],
                )?;
                transaction.execute(
                    "DELETE FROM chunks WHERE workspace_id = ?1 AND channel_id = ?2",
                    params![workspace_id, channel_id],
                )?;

                let mut inserted = Vec::with_capacity(chunks.len());
                for chunk in &chunks {
                    let kind = match chunk.kind {
                        ChunkKind::Thread => "thread",
                        ChunkKind::Channel => "channel",
                    };
                    transaction.execute(
                        "INSERT OR IGNORE INTO chunks (workspace_id, channel_id, kind,
                            thread_ts, header, body, start_ts_ms, end_ts_ms,
                            content_hash, indexed_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        params![
                            workspace_id,
                            chunk.channel_id,
                            kind,
                            chunk.thread_ts,
                            chunk.header,
                            chunk.body,
                            chunk.start_ts_ms,
                            chunk.end_ts_ms,
                            chunk.content_hash,
                            indexed_at,
                        ],
                    )?;
                    let chunk_id = transaction.last_insert_rowid();
                    inserted.push(chunk_id);
                    for message_ts in &chunk.message_ts {
                        transaction.execute(
                            "INSERT OR IGNORE INTO chunk_messages (chunk_id, message_ts)
                             VALUES (?1, ?2)",
                            params![chunk_id, message_ts],
                        )?;
                    }
                }
                transaction.commit()?;
                Ok(inserted)
            })
            .map_err(|err| ModuleError::Init(err.to_string()))?;

        info!(
            module = "indexing.chunker",
            channel = %channel_id,
            chunks = rowids.len(),
            "channel indexed"
        );
        Ok(rowids)
    }

    /// Edit/delete invalidation (PSD 6.2): resolve the mutated message's
    /// (channel_id, ts) from its SQLite rowid, purge every chunk carrying
    /// that ts, and re-chunk the channel. Tombstones need no re-chunk of
    /// content (the read filters `is_deleted = 0`), but the purge+reindex
    /// keeps both paths uniform.
    pub fn handle_mutation(
        &self,
        workspace_id: &str,
        rowid: i64,
        _is_deleted: bool,
    ) -> Result<Vec<i64>, ModuleError> {
        let host = self.host()?;
        let location: Option<(String, String)> = host
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT channel_id, ts FROM messages WHERE rowid = ?1",
                )?;
                let mut rows = statement.query(params![rowid])?;
                if let Some(row) = rows.next()? {
                    Ok(Some((row.get(0)?, row.get(1)?)))
                } else {
                    Ok(None)
                }
            })
            .map_err(|err| ModuleError::Init(err.to_string()))?;

        let Some((channel_id, message_ts)) = location else {
            return Ok(Vec::new()); // unknown rowid: nothing to invalidate
        };

        // Purge the chunks carrying this message (scoped to the channel),
        // then re-chunk.
        host.with_connection(|connection| {
            connection.execute(
                "DELETE FROM chunk_messages WHERE chunk_id IN
                   (SELECT id FROM chunks WHERE workspace_id = ?1 AND channel_id = ?2
                      AND id IN (SELECT chunk_id FROM chunk_messages WHERE message_ts = ?3))",
                params![workspace_id, channel_id, message_ts],
            )?;
            connection.execute(
                "DELETE FROM chunks WHERE workspace_id = ?1 AND channel_id = ?2
                   AND id IN (SELECT chunk_id FROM chunk_messages WHERE message_ts = ?3)",
                params![workspace_id, channel_id, message_ts],
            )?;
            Ok(())
        })
        .map_err(|err| ModuleError::Init(err.to_string()))?;

        self.index_channel(workspace_id, &channel_id)
    }

    /// P1-5 startup reconciliation: re-index every channel whose messages
    /// are not fully covered by `chunk_messages`. Historical state — e.g.
    /// replies ingested before the ingest-event fix, or chunks lost to a
    /// crash mid-write — would otherwise stay stale forever, starving
    /// search, extraction evidence and timelines of reply content.
    /// Idempotent: `index_channel` rebuilds a channel's chunks wholesale.
    pub fn catch_up_stale_channels(&self) -> Result<Vec<(String, String)>, ModuleError> {
        let host = self.host()?;
        let stale: Vec<(String, String)> = host
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT m.workspace_id, m.channel_id
                     FROM messages m
                     WHERE NOT EXISTS (
                         SELECT 1 FROM chunk_messages cm
                         JOIN chunks c ON c.id = cm.chunk_id
                         WHERE c.workspace_id = m.workspace_id
                           AND c.channel_id = m.channel_id
                           AND cm.message_ts = m.ts
                     )
                     GROUP BY m.workspace_id, m.channel_id",
                )?;
                let rows = statement
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .map_err(|err| ModuleError::Init(err.to_string()))?;
        for (workspace_id, channel_id) in &stale {
            self.index_channel(workspace_id, channel_id)?;
        }
        Ok(stale)
    }

    /// Hash helper surfaced for tests (PSD 6.2 SHA-256 dedup).
    pub fn hash_of(header: &str, body: &str) -> String {
        content_hash(header, body)
    }
}
