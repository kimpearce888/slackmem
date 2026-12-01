//! Shared layer of the `indexing` feature (PSD 6.2 shared layer, tasks.json
//! `P3-01`).
//!
//! * [`chunker`] — the pure Thread-Atomic Chunker engine (token budgeting,
//!   silence-window partitioning, metadata headers, SHA-256 hashes),
//! * [`schema`] — the `chunks` / `chunk_messages` tables this manager
//!   registers as a versioned migration.

use std::sync::Arc;

pub mod chunker;
pub mod schema;

/// Type-erased chunker handle (PSD 4.1, P3-01) — lives in the feature-level
/// `shared/` so the manager survives subfeature removability (PSD 8.2).
#[derive(Clone)]
pub struct ChunkerHandle {
    /// Index one channel: `(&workspace_id, &channel_id)` → chunk rowids.
    pub index_channel: Arc<
        dyn Fn(&str, &str) -> futures::future::BoxFuture<'static, Result<Vec<i64>, String>>
            + Send
            + Sync,
    >,
    /// Handle one message mutation: `(&workspace_id, rowid, is_deleted)` →
    /// touched chunk rowids (purge + re-chunk).
    pub handle_mutation: Arc<
        dyn Fn(&str, i64, bool) -> futures::future::BoxFuture<'static, Result<Vec<i64>, String>>
            + Send
            + Sync,
    >,
}
