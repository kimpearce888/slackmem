//! FTS5 lexical retrieval (PSD 6.2 subfeature 1, tasks.json `P3-02`).
//!
//! * `chunks_fts` — an EXTERNAL-CONTENT FTS5 virtual table over
//!   `chunks(body, header)` with the **porter unicode61** tokenizer,
//! * **synchronous sync triggers** — AFTER INSERT/UPDATE/DELETE on
//!   `chunks` keep the index in lockstep (edit/delete invalidation on the
//!   chunker side flows through automatically),
//! * **synchronous BM25 Top-50 retrieval** with structured pre-filtering
//!   (PSD 6.2 shared-layer parser: `#channel`, `@user`, `from:`/`to:`).

use std::sync::Arc;

use rusqlite::types::Value;
use rusqlite::params_from_iter;
use tracing::info;

use crate::core::module_registry::ModuleError;
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::search::shared::prefilter::{self, Prefilter};
use crate::features::search::shared::SearchHit;

/// BM25 retrieval width (PSD 6.2: synchronous Top-50).
pub const RETRIEVAL_LIMIT: i64 = 50;

/// `chunks_fts` + sync triggers (PSD 6.2 subfeature 1). The migration runs
/// after the indexing chunks schema (codegen attaches roots in sorted
/// order: `indexing` < `search`), so the external-content table and the
/// triggers can reference `chunks` safely; existing rows are backfilled.
pub const FTS_SCHEMA_V1: crate::core::module_registry::ModuleMigration =
    crate::core::module_registry::ModuleMigration {
        version: 1,
        sql: "CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
                body, header,
                content='chunks', content_rowid='id',
                tokenize=\"porter unicode61\"
              );
              INSERT INTO chunks_fts(rowid, body, header)
                SELECT id, body, header FROM chunks;
              CREATE TRIGGER chunks_fts_ai AFTER INSERT ON chunks BEGIN
                INSERT INTO chunks_fts(rowid, body, header)
                  VALUES (new.id, new.body, new.header);
              END;
              CREATE TRIGGER chunks_fts_ad AFTER DELETE ON chunks BEGIN
                INSERT INTO chunks_fts(chunks_fts, rowid, body, header)
                  VALUES ('delete', old.id, old.body, old.header);
              END;
              CREATE TRIGGER chunks_fts_au AFTER UPDATE OF body, header ON chunks BEGIN
                INSERT INTO chunks_fts(chunks_fts, rowid, body, header)
                  VALUES ('delete', old.id, old.body, old.header);
                INSERT INTO chunks_fts(rowid, body, header)
                  VALUES (new.id, new.body, new.header);
              END;",
    };

/// The lexical scorer as a shareable service (PSD 4.1 payload).
///
/// Holds the composition-root `OnceLock` slot (not a snapshot) so the
/// DatabaseHost is resolved LAZILY at first use — migrations fill the
/// slot after module init (a lesson the P4-02 QA harness surfaced).
#[derive(Clone)]
pub struct FtsService {
    host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
}

impl FtsService {
    pub fn new(host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>) -> Self {
        Self { host_slot }
    }

    fn host(&self) -> Result<Arc<DatabaseHost>, ModuleError> {
        self.host_slot
            .get()
            .cloned()
            .ok_or_else(|| ModuleError::Init("database host unavailable".into()))
    }

    /// Parse the raw query, apply the structured pre-filters, and run the
    /// synchronous BM25 retrieval (best-first, Top-50). Free-text-less
    /// queries return an empty list (BM25 has nothing to score).
    pub fn search(
        &self,
        workspace_id: &str,
        raw_query: &str,
    ) -> Result<Vec<SearchHit>, ModuleError> {
        let Prefilter {
            text,
            channels,
            users,
            from_ms,
            to_ms,
        } = prefilter::parse(raw_query);
        let expression = prefilter::match_expression(&text);
        if expression.is_empty() {
            return Ok(Vec::new());
        }

        // Dynamic SQL: fixed anchors (?1 MATCH, ?2 workspace) + structured
        // pre-filter clauses appended in order.
        let mut clauses = vec![
            "chunks_fts MATCH ?1".to_string(),
            "AND c.workspace_id = ?2".to_string(),
        ];
        let mut values = vec![
            Value::Text(expression.clone()),
            Value::Text(workspace_id.to_string()),
        ];

        if !channels.is_empty() {
            let placeholders = (0..channels.len())
                .map(|index| format!("?{}", values.len() + 1 + index))
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!(
                "AND c.channel_id IN (SELECT id FROM channels
                    WHERE workspace_id = ?2 AND name IN ({placeholders}))"
            ));
            values.extend(channels.iter().cloned().map(Value::Text));
        }

        if !users.is_empty() {
            let placeholders = (0..users.len())
                .map(|index| format!("?{}", values.len() + 1 + index))
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!(
                "AND c.id IN (SELECT cm.chunk_id FROM chunk_messages cm
                    JOIN messages m ON m.workspace_id = c.workspace_id
                        AND m.ts = cm.message_ts
                    JOIN users u ON u.id = m.user_id
                    WHERE u.name IN ({placeholders}))"
            ));
            values.extend(users.iter().cloned().map(Value::Text));
        }

        if let Some(lower) = from_ms {
            values.push(Value::Integer(lower));
            clauses.push(format!("AND c.end_ts_ms >= ?{}", values.len()));
        }
        if let Some(upper) = to_ms {
            values.push(Value::Integer(upper));
            clauses.push(format!("AND c.start_ts_ms <= ?{}", values.len()));
        }

        let sql = format!(
            "SELECT c.id, c.start_ts_ms
             FROM chunks_fts
             JOIN chunks c ON c.id = chunks_fts.rowid
             WHERE {}
             ORDER BY bm25(chunks_fts)
             LIMIT {}",
            clauses.join(" "),
            RETRIEVAL_LIMIT
        );

        let host = self.host()?;
        let hits = host
            .with_connection(|connection| {
                let mut statement = connection.prepare(&sql)?;
                let rows = statement
                    .query_map(params_from_iter(values.iter()), |row| {
                        Ok(SearchHit {
                            chunk_id: row.get(0)?,
                            start_ts_ms: row.get(1)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .map_err(|err| ModuleError::Init(err.to_string()))?;

        info!(
            module = "search.fts5_lexical",
            hits = hits.len(),
            "bm25 retrieval"
        );
        Ok(hits)
    }
}
