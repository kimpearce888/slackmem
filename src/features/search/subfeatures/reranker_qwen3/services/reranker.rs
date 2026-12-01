//! Reranking pipeline (PSD 6.2 subfeature 3, tasks.json `P4-01`).
//!
//! Scores the top-40 fused (RRF) candidates through the rerank backend,
//! enforces the **hard 0.25 abstention threshold**, keeps a **top-K that
//! fits the Memory Window budget** (PSD 6.2/6.4: deterministic `chars/4`
//! token estimate over header + body), and **re-sorts the survivors
//! chronologically** (`start_ts_ms ASC`) — the order the assistant's
//! Memory Window presents them in.

use std::sync::{Arc, Mutex};

use rusqlite::types::Value;
use rusqlite::params_from_iter;
use tracing::info;

use crate::core::module_registry::ModuleError;
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::search::shared::{FusedHit, RankedChunk};
use super::backend::RerankBackend;

/// PSD 6.2: only the top-40 fused candidates are re-scored.
pub const RERANK_CANDIDATES: usize = 40;
/// PSD 6.2 hard abstention threshold: candidates below 0.25 are dropped.
pub const ABSTENTION_THRESHOLD: f32 = 0.25;
/// PSD 6.2/6.4 Memory Window budget the final top-K must fit (tokens,
/// deterministic `chars/4` estimate — the P4-02 assistant consumes this).
pub const MEMORY_WINDOW_TOKENS: u64 = 6000;

/// Deterministic token estimate (`ceil(chars / 4)` — same estimator as the
/// Thread-Atomic Chunker).
fn token_estimate(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// The reranker as a shareable service (PSD 4.1 payload).
#[derive(Clone)]
pub struct RerankerService {
    /// Composition-root slot — resolved LAZILY (see VectorIndexer note).
    host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    backend: Arc<Mutex<Box<dyn RerankBackend>>>,
}

impl RerankerService {
    pub fn new(
        host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
        backend: Box<dyn RerankBackend>,
    ) -> Self {
        Self {
            host_slot,
            backend: Arc::new(Mutex::new(backend)),
        }
    }

    /// Swap the engine (tests inject the deterministic backend).
    pub fn replace_backend(&self, backend: Box<dyn RerankBackend>) {
        *self.backend.lock().expect("backend lock") = backend;
    }

    fn host(&self) -> Result<Arc<DatabaseHost>, ModuleError> {
        self.host_slot
            .get()
            .cloned()
            .ok_or_else(|| ModuleError::Init("database host unavailable".into()))
    }

    /// Fetch `header || char(10) || body` + start_ts for candidate ids
    /// (own SQL through the core DatabaseHost).
    fn load_candidates(
        &self,
        workspace_id: &str,
        chunk_ids: &[i64],
    ) -> Result<Vec<(i64, String, i64)>, ModuleError> {
        if chunk_ids.is_empty() {
            return Ok(Vec::new());
        }
        let host = self.host()?;
        let values: Vec<Value> = chunk_ids
            .iter()
            .map(|id| Value::Integer(*id))
            .chain([Value::Text(workspace_id.to_string())])
            .collect();
        let placeholders = (1..=chunk_ids.len())
            .map(|index| format!("?{index}"))
            .collect::<Vec<_>>()
            .join(", ");
        host.with_connection(|connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT id, header || char(10) || body, start_ts_ms
                 FROM chunks
                 WHERE id IN ({placeholders}) AND workspace_id = ?{}",
                chunk_ids.len() + 1
            ))?;
            let mut rows = statement
                .query_map(params_from_iter(values.iter()), |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let position: std::collections::HashMap<i64, usize> = chunk_ids
                .iter()
                .enumerate()
                .map(|(rank, id)| (*id, rank))
                .collect();
            rows.sort_by_key(|(id, _, _)| position.get(id).copied().unwrap_or(usize::MAX));
            Ok(rows)
        })
        .map_err(|err| ModuleError::Init(err.to_string()))
    }

    /// The full PSD 6.2 pipeline: top-40 candidates → backend scores →
    /// 0.25 abstention → Memory Window top-K → chronological re-sort.
    pub fn rerank(
        &self,
        workspace_id: &str,
        query: &str,
        fused: &[FusedHit],
    ) -> Result<Vec<RankedChunk>, ModuleError> {
        let candidates: Vec<i64> = fused
            .iter()
            .take(RERANK_CANDIDATES)
            .map(|hit| hit.hit.chunk_id)
            .collect();
        let loaded = self.load_candidates(workspace_id, &candidates)?;
        if loaded.is_empty() {
            return Ok(Vec::new());
        }

        let texts: Vec<String> = loaded.iter().map(|(_, text, _)| text.clone()).collect();
        let scores = self
            .backend
            .lock()
            .expect("backend lock")
            .rerank(query, &texts)
            .map_err(|err| ModuleError::Init(err))?;

        // 0.25 abstention threshold (hard).
        let mut survivors: Vec<(i64, i64, f32)> = loaded
            .iter()
            .zip(&scores)
            .filter(|(_, score)| **score >= ABSTENTION_THRESHOLD)
            .map(|((id, _, start), score)| (*id, *start, *score))
            .collect();
        let dropped_below_threshold = loaded.len() - survivors.len();

        // Rank by score (best first), then keep the top-K that fits the
        // Memory Window budget.
        survivors.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        let mut budget = 0u64;
        let mut kept: Vec<(i64, i64, f32)> = Vec::new();
        let mut dropped_over_budget = 0usize;
        let texts_by_id: std::collections::HashMap<i64, &String> =
            loaded.iter().map(|(id, text, _)| (*id, text)).collect();
        for (id, start, score) in survivors {
            let tokens = texts_by_id
                .get(&id)
                .map(|text| token_estimate(text))
                .unwrap_or(0);
            if budget + tokens > MEMORY_WINDOW_TOKENS {
                dropped_over_budget += 1;
                continue;
            }
            budget += tokens;
            kept.push((id, start, score));
        }

        // Final order: chronological (start_ts ASC) — PSD 6.2.
        kept.sort_by_key(|(_, start, _)| *start);
        info!(
            module = "search.reranker_qwen3",
            selected = kept.len(),
            dropped_below_threshold,
            dropped_over_budget,
            budget_tokens = budget,
            "rerank complete"
        );
        Ok(kept
            .into_iter()
            .map(|(chunk_id, start_ts_ms, score)| RankedChunk {
                chunk_id,
                start_ts_ms,
                score,
            })
            .collect())
    }
}
