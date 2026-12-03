//! Core Slack SQLite schema — registered by the `collection` manager
//! (PSD 6.1, tasks.json `P2-02`).
//!
//! One versioned migration creating every core table the collection and
//! downstream features rely on, with the composite indexes the search and
//! intelligence features query through. Idempotency keys follow PSD 6.1:
//! messages are unique per `(workspace_id, channel_id, ts)`.

use crate::core::module_registry::ModuleMigration;

/// Core Slack tables + composite indexes (PSD 6.1 manager duty).
pub const SLACK_SCHEMA_V1: ModuleMigration = ModuleMigration {
    version: 1,
    sql: "CREATE TABLE IF NOT EXISTS workspaces (
            id       TEXT PRIMARY KEY,
            name     TEXT NOT NULL,
            team_url TEXT
          );

          CREATE TABLE IF NOT EXISTS channels (
            workspace_id TEXT    NOT NULL,
            id           TEXT    NOT NULL,
            name         TEXT    NOT NULL,
            is_private   INTEGER NOT NULL DEFAULT 0,
            is_archived  INTEGER NOT NULL DEFAULT 0,
            is_member    INTEGER NOT NULL DEFAULT 0,
            purpose      TEXT,
            PRIMARY KEY (workspace_id, id)
          );

          CREATE TABLE IF NOT EXISTS users (
            id        TEXT PRIMARY KEY,
            name      TEXT NOT NULL,
            real_name TEXT,
            is_bot    INTEGER NOT NULL DEFAULT 0,
            deleted   INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL
          );

          CREATE TABLE IF NOT EXISTS messages (
            workspace_id TEXT    NOT NULL,
            channel_id   TEXT    NOT NULL,
            ts           TEXT    NOT NULL,
            user_id      TEXT,
            text         TEXT    NOT NULL DEFAULT '',
            thread_ts    TEXT,
            reply_count  INTEGER,
            edited       INTEGER NOT NULL DEFAULT 0,
            is_deleted   INTEGER NOT NULL DEFAULT 0,
            ingested_at  TEXT    NOT NULL,
            PRIMARY KEY (workspace_id, channel_id, ts)
          );
          CREATE INDEX IF NOT EXISTS idx_messages_channel_ts
            ON messages (workspace_id, channel_id, ts DESC);
          CREATE INDEX IF NOT EXISTS idx_messages_thread
            ON messages (workspace_id, channel_id, thread_ts)
            WHERE thread_ts IS NOT NULL;
          CREATE INDEX IF NOT EXISTS idx_messages_user_ts
            ON messages (workspace_id, user_id, ts);

          CREATE TABLE IF NOT EXISTS reactions (
            workspace_id TEXT NOT NULL,
            channel_id   TEXT NOT NULL,
            message_ts   TEXT NOT NULL,
            name         TEXT NOT NULL,
            user_id      TEXT NOT NULL,
            PRIMARY KEY (workspace_id, channel_id, message_ts, name, user_id)
          );

          CREATE TABLE IF NOT EXISTS sync_state (
            workspace_id TEXT NOT NULL,
            channel_id   TEXT NOT NULL,
            kind         TEXT NOT NULL,
            oldest_ts    TEXT,
            newest_ts    TEXT,
            cursor       TEXT,
            updated_at   TEXT NOT NULL,
            PRIMARY KEY (workspace_id, channel_id, kind)
          );

          CREATE TABLE IF NOT EXISTS app_meta (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
          );
          CREATE TABLE IF NOT EXISTS thread_sync_queue (
            workspace_id TEXT    NOT NULL,
            channel_id   TEXT    NOT NULL,
            thread_ts    TEXT    NOT NULL,
            state        TEXT    NOT NULL DEFAULT 'pending',
            attempts     INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (workspace_id, channel_id, thread_ts)
          );",
};
