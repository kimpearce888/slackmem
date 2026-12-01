//! `chunks` / `chunk_messages` schema — registered by the `indexing`
//! manager (PSD 6.2 shared layer, tasks.json `P3-01`).
//!
//! * `chunks` — one row per Thread-Atomic Chunk (header, body, ts bounds,
//!   SHA-256 `content_hash`, and the `vector_indexed_at` slot the
//!   semantic_vector subfeature commits only after HNSW persistence),
//! * `chunk_messages` — the invalidation mapping chunk ↔ message ts
//!   (drives edit/delete re-chunking on `CollectionEvent::MessageMutated`).

use crate::core::module_registry::ModuleMigration;

/// Indexing tables + indexes (PSD 6.2 shared layer duty).
pub const CHUNKS_SCHEMA_V1: ModuleMigration = ModuleMigration {
    version: 1,
    sql: "CREATE TABLE IF NOT EXISTS chunks (
            id               INTEGER PRIMARY KEY,
            workspace_id     TEXT    NOT NULL,
            channel_id       TEXT    NOT NULL,
            kind             TEXT    NOT NULL,
            thread_ts        TEXT,
            header           TEXT    NOT NULL,
            body             TEXT    NOT NULL,
            start_ts_ms      INTEGER NOT NULL,
            end_ts_ms        INTEGER NOT NULL,
            content_hash     TEXT    NOT NULL,
            indexed_at       TEXT    NOT NULL,
            vector_indexed_at TEXT
          );
          CREATE UNIQUE INDEX IF NOT EXISTS idx_chunks_hash
            ON chunks (workspace_id, channel_id, content_hash);
          CREATE INDEX IF NOT EXISTS idx_chunks_channel_ts
            ON chunks (workspace_id, channel_id, start_ts_ms);

          CREATE TABLE IF NOT EXISTS chunk_messages (
            chunk_id    INTEGER NOT NULL,
            message_ts  TEXT    NOT NULL,
            PRIMARY KEY (chunk_id, message_ts)
          );
          CREATE INDEX IF NOT EXISTS idx_chunk_messages_ts
            ON chunk_messages (message_ts);",
};
