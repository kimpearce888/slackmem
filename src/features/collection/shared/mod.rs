//! Shared layer of the `collection` feature (PSD 6.1).
//!
//! * [`dto`] — canonical Slack wire types (fixtures-verified),
//! * [`schema`] — the core SQLite tables this manager registers
//!   (`workspaces`, `channels`, `users`, `messages`, `reactions`,
//!   `sync_state`, `thread_sync_queue`) as a versioned migration,
//! * [`repo`] — idempotent `(workspace_id, channel_id, ts)` upsert
//!   repository executed through the core DatabaseHost,
//! * [`normalizer`] — markup/mention/block-kit text normalizer,
//! * [`rate_limiter`] — per-workspace Gentle/Normal token pacing with
//!   429 `Retry-After` handling.

pub mod cache_import;
pub mod dto;
pub mod normalizer;
pub mod rate_limiter;
pub mod repo;
pub mod schema;
