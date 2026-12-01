//! Retrieval bridge (PSD 4.1 shared-services slot, tasks.json `P4-02`).
//!
//! The `search` feature publishes its hybrid `search_and_rank` pipeline
//! here at manager start; the `qa` feature pulls it for answer prompting.
//! Both sides exchange ONLY core types — no cross-feature code imports
//! (PSD 8.2 / verify.sh). Removing the search feature leaves the slot
//! empty and QA degrades to an empty transcript (graceful).

use std::sync::{Arc, Mutex};

/// One ranked chunk crossing the feature boundary (core-owned mirror of
/// the search feature's `RankedChunk`).
#[derive(Debug, Clone, PartialEq)]
pub struct RankedChunkLite {
    pub chunk_id: i64,
    pub start_ts_ms: i64,
    pub score: f32,
}

/// `(&workspace_id, &query)` → best-first ranked chunks.
pub type SearchAndRankFn = Arc<
    dyn Fn(&str, &str) -> futures::future::BoxFuture<'static, Result<Vec<RankedChunkLite>, String>>
        + Send
        + Sync,
>;

static SLOT: Mutex<Option<SearchAndRankFn>> = Mutex::new(None);

/// Publish the live retrieval pipeline (search manager start — children
/// are initialized by then, so the scorer handles exist).
pub fn publish_search_and_rank(pipeline: SearchAndRankFn) {
    *SLOT.lock().expect("retrieval slot lock") = Some(pipeline);
}

/// Take the published pipeline, if any (qa manager init).
pub fn take_search_and_rank() -> Option<SearchAndRankFn> {
    SLOT.lock().expect("retrieval slot lock").clone()
}
