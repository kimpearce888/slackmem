//! Shared layer of the `search` feature (PSD 6.2, tasks.json `P3-02`).
//!
//! * [`prefilter`] — the structured metadata filter parser
//!   (`#channel`, `@user`, `from:`/`to:` date bounds),
//! * [`SearchHit`] / [`LexicalSearchHandle`] — the retrieval result shape
//!   and the type-erased scorer handle the manager downcasts (PSD 4.1).

use std::sync::Arc;

pub mod prefilter;
pub mod retriever;

/// One retrieval result in a scorer's best-first list (rank = position).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// `chunks.id` (== FTS5 rowid).
    pub chunk_id: i64,
    /// Chunk start (chronological tie-breaking, PSD 6.2).
    pub start_ts_ms: i64,
}

/// One fused retrieval result (Reciprocal Rank Fusion, PSD 6.2).
#[derive(Debug, Clone, PartialEq)]
pub struct FusedHit {
    pub hit: SearchHit,
    /// `RRF(c) = Σ 1 / (60 + rank_s(c))` across active scorers.
    pub rrf_score: f64,
}

/// Type-erased semantic scorer + background embedder handle (PSD 4.1,
/// tasks.json `P3-03`) — feature-level `shared/` so the manager survives
/// subfeature removability (PSD 8.2).
#[derive(Clone)]
pub struct VectorSearchHandle {
    /// Embed + index + persist + commit ONE batch of pending chunks:
    /// `(&workspace_id)` → number processed.
    pub run_pending: Arc<
        dyn Fn(&str) -> futures::future::BoxFuture<'static, Result<usize, String>> + Send + Sync,
    >,
    /// K-nearest chunks for a query text, best-first by cosine
    /// similarity, shaped as scorer hits — `(&workspace_id, &query_text, k)`.
    pub search: Arc<
        dyn Fn(&str, &str, usize) -> futures::future::BoxFuture<'static, Result<Vec<SearchHit>, String>>
            + Send
            + Sync,
    >,
}

/// One re-ranked chunk (PSD 6.2, tasks.json `P4-01`) — the Memory
/// Window's final payload, already chronologically ordered by the service.
#[derive(Debug, Clone, PartialEq)]
pub struct RankedChunk {
    pub chunk_id: i64,
    pub start_ts_ms: i64,
    /// Reranker relevance score (0.25 threshold enforced upstream).
    pub score: f32,
}

/// Type-erased reranker handle (PSD 4.1, tasks.json `P4-01`) — the search
/// manager downcasts it for `search_and_rank`; feature-level `shared/`
/// keeps it removable (PSD 8.2).
#[derive(Clone)]
pub struct RerankerHandle {
    pub rerank: Arc<
        dyn Fn(
                &str,
                &str,
                Vec<FusedHit>,
            ) -> futures::future::BoxFuture<'static, Result<Vec<RankedChunk>, String>>
            + Send
            + Sync,
    >,
}

/// Type-erased lexical scorer handle (PSD 4.1) — lives in the feature-level
/// `shared/` so the manager survives subfeature removability (PSD 8.2).
/// `(&workspace_id, &raw_query)` → best-first hits (rank = list position).
#[derive(Clone)]
pub struct LexicalSearchHandle {
    pub search: Arc<
        dyn Fn(&str, &str) -> futures::future::BoxFuture<'static, Result<Vec<SearchHit>, String>>
            + Send
            + Sync,
    >,
}
