//! Hybrid retrieval core (PSD 6.2, tasks.json `P3-02`/`P3-04`).
//!
//! [`HybridRetriever`] owns the parallel fan-out over every attached
//! scorer (`search.fts5_lexical`, `search.vector_usearch` — whichever are
//! present) and the **Reciprocal Rank Fusion** merger
//! (`RRF(c) = Σ 1 / (60 + rank_s(c))`, 0-based ranks, ties broken
//! chronologically by `start_ts_ms ASC`). Scorer handles are the shared
//! type-erased PSD 4.1 payloads, so the retriever survives subfeature
//! removability: with no scorer attached, retrieval degrades gracefully
//! to an empty result (pure-FTS5 fallback when the semantic scorer is
//! removed, and an empty tree when both are).

use std::sync::{Arc, Mutex};

use super::{FusedHit, LexicalSearchHandle, SearchHit, VectorSearchHandle};

/// PSD 6.2 RRF constant.
pub const RRF_K: f64 = 60.0;

/// One attached scorer's type-erased handle.
#[derive(Clone)]
pub enum ScorerHandle {
    /// BM25 lexical scorer (`search.fts5_lexical`).
    Lexical(LexicalSearchHandle),
    /// Semantic vector scorer (`search.vector_usearch`).
    Vector(VectorSearchHandle),
}

/// The retriever slot: the manager publishes the live retriever here at
/// `init` (after the codegen tree attached the scorer children); the
/// explorer's widget factories pull it lazily at use time. Feature-level
/// static — survives subfeature removability (PSD 8.2).
pub static RETRIEVER_SLOT: Mutex<Option<Arc<HybridRetriever>>> = Mutex::new(None);

/// Publish the retriever for the GUI explorer (PSD 4.1 down-flow).
pub fn publish_retriever(retriever: Arc<HybridRetriever>) {
    *RETRIEVER_SLOT
        .lock()
        .expect("retriever slot lock") = Some(retriever);
}

/// Take the published retriever, if any.
pub fn take_retriever() -> Option<Arc<HybridRetriever>> {
    RETRIEVER_SLOT
        .lock()
        .expect("retriever slot lock")
        .clone()
}

impl ScorerHandle {
    async fn retrieve(
        &self,
        workspace_id: &str,
        raw_query: &str,
    ) -> Result<Vec<SearchHit>, String> {
        match self {
            Self::Lexical(handle) => (handle.search)(workspace_id, raw_query).await,
            Self::Vector(handle) => (handle.search)(workspace_id, raw_query, 50).await,
        }
    }

    fn capability_id(&self) -> &'static str {
        match self {
            Self::Lexical(_) => "search.fts5_lexical",
            Self::Vector(_) => "search.vector_usearch",
        }
    }
}

/// Parallel FTS5 + USearch hybrid retriever with RRF fusion (PSD 6.2).
#[derive(Clone, Default)]
pub struct HybridRetriever {
    scorers: Vec<ScorerHandle>,
}

impl HybridRetriever {
    pub fn new(scorers: Vec<ScorerHandle>) -> Self {
        Self { scorers }
    }

    /// Attached scorer capability ids (diagnostics/logs).
    pub fn scorer_ids(&self) -> Vec<&'static str> {
        self.scorers.iter().map(ScorerHandle::capability_id).collect()
    }

    /// Run every scorer IN PARALLEL (tokio::join! over the fan-out) and
    /// fuse their best-first lists with RRF (PSD 6.2). No scorer attached
    /// → empty list, never an error.
    pub async fn retrieve(
        &self,
        workspace_id: &str,
        raw_query: &str,
    ) -> Result<Vec<FusedHit>, String> {
        let mut lists: Vec<Vec<SearchHit>> = Vec::with_capacity(self.scorers.len());
        // Each scorer is an independent Arc'd closure — drive them
        // concurrently and collect in deterministic (attachment) order.
        let futures: Vec<_> = self
            .scorers
            .iter()
            .map(|scorer| scorer.retrieve(workspace_id, raw_query))
            .collect();
        let results = futures::future::join_all(futures).await;
        for result in results {
            lists.push(result?);
        }
        Ok(Self::fuse(lists))
    }

    /// Reciprocal Rank Fusion across best-first lists (PSD 6.2, k = 60).
    /// Ties fall back to chronological order (`start_ts_ms ASC`).
    pub fn fuse(lists: Vec<Vec<SearchHit>>) -> Vec<FusedHit> {
        let mut scores: std::collections::HashMap<(i64, i64), f64> =
            std::collections::HashMap::new();
        for list in &lists {
            for (rank, hit) in list.iter().enumerate() {
                let key = (hit.chunk_id, hit.start_ts_ms);
                *scores.entry(key).or_insert(0.0) += 1.0 / (RRF_K + rank as f64);
            }
        }
        let mut fused: Vec<FusedHit> = scores
            .into_iter()
            .map(|((chunk_id, start_ts_ms), rrf_score)| FusedHit {
                hit: SearchHit {
                    chunk_id,
                    start_ts_ms,
                },
                rrf_score,
            })
            .collect();
        fused.sort_by(|a, b| {
            b.rrf_score
                .partial_cmp(&a.rrf_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.hit.start_ts_ms.cmp(&b.hit.start_ts_ms))
                .then(a.hit.chunk_id.cmp(&b.hit.chunk_id))
        });
        fused
    }
}
