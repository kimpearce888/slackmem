//! Vector indexing pipeline (PSD 6.2 subfeature 2, tasks.json `P3-03`).
//!
//! A batched background embedder over a **memory-mapped usearch HNSW**
//! (`vectors.usearch`, `ScalarKind::F16`, `MetricKind::Cos`, `M=16`,
//! `ef_construction=128`, `ef_search=64`) with the PSD-mandated
//! **crash-safe commit ordering**: chunks are embedded in batches of 64,
//! added to the index, the index is PERSISTED, and only then is
//! `chunks.vector_indexed_at` committed — a crash anywhere before the
//! commit leaves the chunk pending and the next pass re-embeds it
//! (idempotent: re-adding an existing key simply refreshes it).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::params_from_iter;
use rusqlite::types::Value;
use tracing::info;

use crate::core::module_registry::ModuleError;
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::search::shared::SearchHit;
use super::backend::{EmbeddingBackend, MRL_DIMENSIONS};

/// PSD 6.2: embed in batches of 64.
pub const EMBED_BATCH_SIZE: usize = 64;
/// HNSW connectivity `M` (PSD 6.2).
pub const HNSW_M: usize = 16;
/// `ef_construction` (PSD 6.2 `ef_add`).
pub const HNSW_EF_CONSTRUCTION: usize = 128;
/// `ef_search` (PSD 6.2).
pub const HNSW_EF_SEARCH: usize = 64;
/// Retrieval width for the semantic scorer (Top-50 parity with lexical).
pub const RETRIEVAL_LIMIT: usize = 50;

/// Locked HNSW options (PSD 6.2 subfeature 2).
fn hnsw_options() -> usearch::IndexOptions {
    usearch::IndexOptions {
        dimensions: MRL_DIMENSIONS,
        metric: usearch::MetricKind::Cos,
        quantization: usearch::ScalarKind::F16,
        connectivity: HNSW_M,
        expansion_add: HNSW_EF_CONSTRUCTION,
        expansion_search: HNSW_EF_SEARCH,
        multi: false,
    }
}

/// The vector indexer as a shareable service (PSD 4.1 payload).
#[derive(Clone)]
pub struct VectorIndexer {
    /// Composition-root slot — resolved LAZILY (migrations fill it after
    /// module init; the P4-02 QA harness surfaced the snapshot bug).
    host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    backend: Arc<Mutex<Box<dyn EmbeddingBackend>>>,
    index_path: PathBuf,
    index: Arc<Mutex<Option<Arc<usearch::Index>>>>,
}

impl VectorIndexer {
    pub fn new(
        host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
        index_path: PathBuf,
        backend: Box<dyn EmbeddingBackend>,
    ) -> Self {
        Self {
            host_slot,
            backend: Arc::new(Mutex::new(backend)),
            index_path,
            index: Arc::new(Mutex::new(None)),
        }
    }

    fn host(&self) -> Result<Arc<DatabaseHost>, ModuleError> {
        self.host_slot
            .get()
            .cloned()
            .ok_or_else(|| ModuleError::Init("database host unavailable".into()))
    }

    /// Open (or restore) the HNSW index. An existing `vectors.usearch` is
    /// restored so previously committed vectors stay searchable without
    /// re-embedding; a fresh index is created otherwise.
    fn open_index(&self, expected_capacity: usize) -> Result<Arc<usearch::Index>, String> {
        let mut guard = self.index.lock().expect("index lock");
        if let Some(index) = guard.as_ref() {
            return Ok(Arc::clone(index));
        }
        let index = if self.index_path.exists() {
            let index = usearch::Index::restore(self.index_path.to_str().expect("utf8 path"))
                .map_err(|err| format!("usearch restore failed: {err}"))?;
            // A restored index carries the capacity it was saved with —
            // grow it before any further insertions.
            index
                .reserve(index.size() + expected_capacity.max(EMBED_BATCH_SIZE))
                .map_err(|err| format!("usearch reserve failed: {err}"))?;
            Arc::new(index)
        } else {
            let index = usearch::Index::new(&hnsw_options())
                .map_err(|err| format!("usearch create failed: {err}"))?;
            index
                .reserve(expected_capacity.max(EMBED_BATCH_SIZE))
                .map_err(|err| format!("usearch reserve failed: {err}"))?;
            Arc::new(index)
        };
        *guard = Some(Arc::clone(&index));
        Ok(index)
    }

    /// Embed + index + persist + commit ONE batch of pending chunks
    /// (PSD 6.2). Returns how many chunks were processed.
    pub fn run_pending(&self, workspace_id: &str) -> Result<usize, ModuleError> {
        let host = self.host()?;
        let pending: Vec<(i64, String)> = host
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT id, header || char(10) || body
                     FROM chunks
                     WHERE workspace_id = ?1 AND vector_indexed_at IS NULL
                     ORDER BY id
                     LIMIT ?2",
                )?;
                let rows = statement
                    .query_map(
                        params_from_iter([
                            Value::Text(workspace_id.to_string()),
                            Value::Integer(EMBED_BATCH_SIZE as i64),
                        ]),
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .map_err(|err| ModuleError::Init(err.to_string()))?;
        if pending.is_empty() {
            return Ok(0);
        }

        let texts: Vec<String> = pending.iter().map(|(_, text)| text.clone()).collect();
        let vectors = self
            .backend
            .lock()
            .expect("backend lock")
            .embed_batch(&texts)
            .map_err(|err| ModuleError::Init(err))?;

        // Index + persist BEFORE the commit (crash-safe ordering).
        let index = self.open_index(pending.len()).map_err(ModuleError::Init)?;
        // Grow the (possibly cached) index if this batch would exceed its
        // capacity — fresh, restored, and cached handles all converge here.
        let headroom = index.size() + pending.len();
        if index.capacity() < headroom {
            index
                .reserve(headroom)
                .map_err(|err| ModuleError::Init(format!("usearch reserve: {err}")))?;
        }
        for ((chunk_id, _), vector) in pending.iter().zip(&vectors) {
            index
                .add(*chunk_id as u64, vector)
                .map_err(|err| ModuleError::Init(format!("usearch add: {err}")))?;
        }
        if let Some(parent) = self.index_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| ModuleError::Init(format!("index dir: {err}")))?;
        }
        // Persist BEFORE the commit — the crash-safe ordering (PSD 6.2).
        index
            .save(self.index_path.to_str().expect("utf8 path"))
            .map_err(|err| ModuleError::Init(format!("usearch save: {err}")))?;

        // HNSW persistence succeeded — NOW commit vector_indexed_at.
        let committed_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs().to_string())
            .unwrap_or_else(|_| "0".to_string());
        let ids: Vec<Value> = pending
            .iter()
            .map(|(chunk_id, _)| Value::Integer(*chunk_id))
            .collect();
        let placeholders = (0..ids.len())
            .map(|offset| format!("?{}", offset + 2))
            .collect::<Vec<_>>()
            .join(", ");
        host.with_connection(|connection| {
            connection.execute(
                &format!(
                    "UPDATE chunks SET vector_indexed_at = ?1
                     WHERE id IN ({placeholders})"
                ),
                params_from_iter(
                    std::iter::once(Value::Text(committed_at.clone())).chain(ids.into_iter()),
                ),
            )?;
            Ok(())
        })
        .map_err(|err| ModuleError::Init(err.to_string()))?;

        info!(
            module = "search.vector_usearch",
            workspace = %workspace_id,
            embedded = pending.len(),
            "batch embedded + persisted"
        );
        Ok(pending.len())
    }

    /// K-nearest chunks for one query vector: `(chunk_id, cosine
    /// similarity)` best-first. Empty when the index does not exist yet.
    pub fn search(
        &self,
        workspace_id: &str,
        query_text: &str,
        k: usize,
    ) -> Result<Vec<(i64, f32)>, ModuleError> {
        if !self.index_path.exists() {
            return Ok(Vec::new());
        }
        let query_vector = self
            .backend
            .lock()
            .expect("backend lock")
            .embed_batch(&[query_text.to_string()])
            .map_err(|err| ModuleError::Init(err))?
            .into_iter()
            .next()
            .ok_or_else(|| ModuleError::Init("empty query embedding".into()))?;
        let index = self.open_index(0).map_err(ModuleError::Init)?;
        let matches = index
            .search(&query_vector, k.min(RETRIEVAL_LIMIT))
            .map_err(|err| ModuleError::Init(format!("usearch search: {err}")))?;
        // usearch Cos distance = 1 - cosine similarity; keep workspace
        // scoping by filtering through the chunks table.
        let keys: Vec<Value> = matches
            .keys
            .iter()
            .map(|key| Value::Integer(*key as i64))
            .collect();
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = (0..keys.len())
            .map(|offset| format!("?{}", offset + 2))
            .collect::<Vec<_>>()
            .join(", ");
        let allowed: std::collections::HashSet<i64> = matches
            .keys
            .iter()
            .map(|key| *key as i64)
            .collect();
        let host = self.host()?;
        let scoped: std::collections::HashSet<i64> = host
            .with_connection(|connection| {
                let mut statement = connection.prepare(&format!(
                    "SELECT id FROM chunks
                     WHERE workspace_id = ?1 AND id IN ({placeholders})"
                ))?;
                let rows = statement
                    .query_map(
                        params_from_iter(
                            std::iter::once(Value::Text(workspace_id.to_string()))
                                .chain(keys.into_iter()),
                        ),
                        |row| row.get::<_, i64>(0),
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows.into_iter().collect())
            })
            .map_err(|err| ModuleError::Init(err.to_string()))?;
        Ok(matches
            .keys
            .iter()
            .zip(&matches.distances)
            .map(|(key, distance)| (*key as i64, 1.0 - *distance))
            .filter(|(chunk_id, _)| scoped.contains(chunk_id) && allowed.contains(chunk_id))
            .collect())
    }

    /// Drop the in-memory index handle (next call re-opens from disk —
    /// used by the crash-recovery test).
    pub fn close_index(&self) {
        *self.index.lock().expect("index lock") = None;
    }

    /// Swap the embedding engine (tests inject the deterministic backend).
    pub fn replace_backend(&self, backend: Box<dyn EmbeddingBackend>) {
        *self.backend.lock().expect("backend lock") = backend;
    }

    /// Every workspace known to the collection layer (background embedder
    /// iterates these).
    pub fn list_workspaces(&self) -> Result<Vec<String>, ModuleError> {
        let host = self.host()?;
        host.with_connection(|connection| {
            let mut statement = connection.prepare("SELECT id FROM workspaces")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(|err| ModuleError::Init(err.to_string()))
    }

    /// Shape one chunk rowid as a SearchHit (the semantic scorer's result
    /// type, shared with the manager's RRF fusion).
    pub fn chunk_start_ts(&self, chunk_id: i64) -> Option<SearchHit> {
        let host = self.host().ok()?;
        host.with_connection(|connection| {
            let mut statement =
                connection.prepare("SELECT id, start_ts_ms FROM chunks WHERE id = ?1")?;
            let mut rows = statement.query([chunk_id])?;
            if let Some(row) = rows.next()? {
                Ok(Some(SearchHit {
                    chunk_id: row.get(0)?,
                    start_ts_ms: row.get(1)?,
                }))
            } else {
                Ok(None)
            }
        })
        .ok()?
    }
}
