//! The bitemporal `knowledge_items` store (PSD 7, tasks.json `P5-02`).
//!
//! Own SQL through the core DatabaseHost (PSD 8.2). Bitemporal model:
//! * `valid_from_ms` / `valid_until_ms` — the thread-activity timeline
//!   the statement was true on (valid time),
//! * `recorded_at_ms` — when the extraction wrote it (transaction time),
//! * superseding (cosine > 0.80, same kind, still valid) stamps the old
//!   row's `valid_until_ms` + `superseded_by` and keeps the full audit
//!   trail.

use std::sync::Arc;

use rusqlite::params;
use tracing::info;

use crate::core::shared_services::database_host::DatabaseHost;
/// The persistence payload (a mirror of the extractor's validated item,
/// defined HERE so the feature-level store imports no subfeature code).
#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeItem {
    pub kind: String,
    pub statement: String,
    pub evidence_message_ts: Vec<String>,
    pub confidence: f64,
    pub quote_snippet: String,
    pub owner_user_id: Option<String>,
}

/// The `intelligence.knowledge_extractor` schema migration (v1: the
/// bitemporal knowledge_items table).
pub const MIGRATION_SQL: &str = "CREATE TABLE IF NOT EXISTS knowledge_items (
            id                 INTEGER PRIMARY KEY AUTOINCREMENT,
            workspace_id       TEXT    NOT NULL,
            channel_id         TEXT    NOT NULL,
            thread_ts          TEXT    NOT NULL,
            kind               TEXT    NOT NULL CHECK (kind IN ('decision','action_item','risk','open_question')),
            statement          TEXT    NOT NULL,
            confidence         REAL    NOT NULL,
            evidence_message_ts TEXT   NOT NULL,
            quote_snippet      TEXT    NOT NULL DEFAULT '',
            valid_from_ms      INTEGER NOT NULL,
            valid_until_ms     INTEGER,
            superseded_by      INTEGER,
            recorded_at_ms     INTEGER NOT NULL
          );
          CREATE INDEX IF NOT EXISTS idx_knowledge_items_thread
            ON knowledge_items (workspace_id, channel_id, thread_ts);
          CREATE INDEX IF NOT EXISTS idx_knowledge_items_active
            ON knowledge_items (workspace_id, kind, valid_until_ms);";

/// The P5-03 lifecycle migration: resolve/dismiss status + assignment.
pub const MIGRATION_V2_SQL: &str = "ALTER TABLE knowledge_items ADD COLUMN status TEXT NOT NULL DEFAULT 'open';
          ALTER TABLE knowledge_items ADD COLUMN owner_user_id TEXT;

          CREATE INDEX IF NOT EXISTS idx_knowledge_items_status
            ON knowledge_items (workspace_id, status);";

/// Item lifecycle status (PSD 6.x Knowledge Inbox).
pub const STATUS_OPEN: &str = "open";
pub const STATUS_RESOLVED: &str = "resolved";
pub const STATUS_DISMISSED: &str = "dismissed";

/// One stored knowledge row.
#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeRow {
    pub id: i64,
    pub kind: String,
    pub statement: String,
    pub confidence: f64,
    pub thread_ts: String,
    pub channel_id: String,
    pub valid_from_ms: i64,
    pub valid_until_ms: Option<i64>,
    pub superseded_by: Option<i64>,
    /// Lifecycle status (v2): open / resolved / dismissed.
    pub status: String,
    /// Assignee Slack user id (v2), e.g. `U03DEVON3`.
    pub owner_user_id: Option<String>,
}

/// Persist one validated extraction; returns the new row id.
pub fn insert_item(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    channel_id: &str,
    thread_ts: &str,
    item: &KnowledgeItem,
    valid_from_ms: i64,
    recorded_at_ms: i64,
) -> Result<i64, String> {
    let evidence = serde_json::to_string(&item.evidence_message_ts)
        .map_err(|err| err.to_string())?;
    host.with_connection(|connection| {
        connection.execute(
            "INSERT INTO knowledge_items
                (workspace_id, channel_id, thread_ts, kind, statement, confidence,
                 evidence_message_ts, quote_snippet, valid_from_ms, recorded_at_ms,
                 owner_user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                workspace_id,
                channel_id,
                thread_ts,
                item.kind,
                item.statement,
                item.confidence,
                evidence,
                item.quote_snippet,
                valid_from_ms,
                recorded_at_ms,
                item.owner_user_id,
            ],
        )?;
        Ok(connection.last_insert_rowid())
    })
    .map_err(|err| err.to_string())
}

/// Still-valid rows of one kind (the supersede candidates, oldest first).
pub fn active_items(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    kind: &str,
) -> Result<Vec<KnowledgeRow>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT id, kind, statement, confidence, thread_ts, channel_id,
                    valid_from_ms, valid_until_ms, superseded_by, status, owner_user_id
             FROM knowledge_items
             WHERE workspace_id = ?1 AND kind = ?2 AND valid_until_ms IS NULL
             ORDER BY valid_from_ms ASC",
        )?;
        let rows = statement
            .query_map(params![workspace_id, kind], |row| {
                Ok(KnowledgeRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    statement: row.get(2)?,
                    confidence: row.get(3)?,
                    thread_ts: row.get(4)?,
                    channel_id: row.get(5)?,
                    valid_from_ms: row.get(6)?,
                    valid_until_ms: row.get(7)?,
                    superseded_by: row.get(8)?,
                    status: row
                        .get::<_, Option<String>>(9)?
                        .unwrap_or_else(|| STATUS_OPEN.to_string()),
                    owner_user_id: row.get(10)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// Bitemporal supersede: stamp the old row's valid-time end + successor.
pub fn supersede_item(
    host: &Arc<DatabaseHost>,
    old_id: i64,
    new_id: i64,
    valid_until_ms: i64,
) -> Result<(), String> {
    host.with_connection(|connection| {
        connection.execute(
            "UPDATE knowledge_items
             SET valid_until_ms = ?3, superseded_by = ?2
             WHERE id = ?1",
            params![old_id, new_id, valid_until_ms],
        )?;
        Ok(())
    })
    .map_err(|err| err.to_string())
}

/// Count rows (tests + diagnostics).
pub fn count_all(host: &Arc<DatabaseHost>) -> Result<i64, String> {
    host.with_connection(|connection| {
        connection.query_row("SELECT COUNT(*) FROM knowledge_items", [], |row| {
            row.get::<_, i64>(0)
        })
    })
    .map_err(|err| err.to_string())
}

/// Full history for one thread (valid + superseded), oldest first — the
/// bitemporal audit trail.
pub fn thread_history(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    channel_id: &str,
    thread_ts: &str,
) -> Result<Vec<KnowledgeRow>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT id, kind, statement, confidence, thread_ts, channel_id,
                    valid_from_ms, valid_until_ms, superseded_by, status, owner_user_id
             FROM knowledge_items
             WHERE workspace_id = ?1 AND channel_id = ?2 AND thread_ts = ?3
             ORDER BY valid_from_ms ASC, id ASC",
        )?;
        let rows = statement
            .query_map(params![workspace_id, channel_id, thread_ts], |row| {
                Ok(KnowledgeRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    statement: row.get(2)?,
                    confidence: row.get(3)?,
                    thread_ts: row.get(4)?,
                    channel_id: row.get(5)?,
                    valid_from_ms: row.get(6)?,
                    valid_until_ms: row.get(7)?,
                    superseded_by: row.get(8)?,
                    status: row
                        .get::<_, Option<String>>(9)?
                        .unwrap_or_else(|| STATUS_OPEN.to_string()),
                    owner_user_id: row.get(10)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// ALL items of a workspace (every kind + status), oldest first — the
/// clustering input for the P5-04 timelines worker.
pub fn load_all_items(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
) -> Result<Vec<KnowledgeRow>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT id, kind, statement, confidence, thread_ts, channel_id,
                    valid_from_ms, valid_until_ms, superseded_by, status, owner_user_id
             FROM knowledge_items
             WHERE workspace_id = ?1
             ORDER BY valid_from_ms ASC, id ASC",
        )?;
        let rows = statement
            .query_map(params![workspace_id], |row| {
                Ok(KnowledgeRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    statement: row.get(2)?,
                    confidence: row.get(3)?,
                    thread_ts: row.get(4)?,
                    channel_id: row.get(5)?,
                    valid_from_ms: row.get(6)?,
                    valid_until_ms: row.get(7)?,
                    superseded_by: row.get(8)?,
                    status: row
                        .get::<_, Option<String>>(9)?
                        .unwrap_or_else(|| STATUS_OPEN.to_string()),
                    owner_user_id: row.get(10)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// Set one item's lifecycle status (resolve/dismiss from the Inbox).
pub fn set_item_status(
    host: &Arc<DatabaseHost>,
    id: i64,
    status: &str,
) -> Result<(), String> {
    host.with_connection(|connection| {
        connection.execute(
            "UPDATE knowledge_items SET status = ?2 WHERE id = ?1",
            params![id, status],
        )?;
        Ok(())
    })
    .map_err(|err| err.to_string())
}

/// Load items for the Inbox with lifecycle/kind filters (newest
/// valid_from first). `kinds` empty = all kinds.
pub fn load_inbox_items(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    statuses: &[&str],
    kinds: &[&str],
) -> Result<Vec<KnowledgeRow>, String> {
    let mut conditions = vec!["workspace_id = ?1".to_string()];
    let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> =
        vec![Box::new(workspace_id.to_string())];
    if !statuses.is_empty() {
        let placeholders = (0..statuses.len())
            .map(|index| format!("?{}", params_vec.len() + 1 + index))
            .collect::<Vec<_>>()
            .join(", ");
        conditions.push(format!("status IN ({placeholders})"));
        for status in statuses {
            params_vec.push(Box::new((*status).to_string()));
        }
    }
    if !kinds.is_empty() {
        let placeholders = (0..kinds.len())
            .map(|index| format!("?{}", params_vec.len() + 1 + index))
            .collect::<Vec<_>>()
            .join(", ");
        conditions.push(format!("kind IN ({placeholders})"));
        for kind in kinds {
            params_vec.push(Box::new((*kind).to_string()));
        }
    }
    let sql = format!(
        "SELECT id, kind, statement, confidence, thread_ts, channel_id,
                valid_from_ms, valid_until_ms, superseded_by, status, owner_user_id
         FROM knowledge_items
         WHERE {}
         ORDER BY valid_from_ms DESC, id DESC",
        conditions.join(" AND ")
    );
    host.with_connection(|connection| {
        let mut statement = connection.prepare(&sql)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params_vec.iter().map(|p| p.as_ref())), |row| {
                Ok(KnowledgeRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    statement: row.get(2)?,
                    confidence: row.get(3)?,
                    thread_ts: row.get(4)?,
                    channel_id: row.get(5)?,
                    valid_from_ms: row.get(6)?,
                    valid_until_ms: row.get(7)?,
                    superseded_by: row.get(8)?,
                    status: row
                        .get::<_, Option<String>>(9)?
                        .unwrap_or_else(|| STATUS_OPEN.to_string()),
                    owner_user_id: row.get(10)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// Extraction counts by kind + status (the settings Intelligence tab).
pub fn status_counts(host: &Arc<DatabaseHost>) -> Result<Vec<(String, String, i64)>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT kind, status, COUNT(*) FROM knowledge_items GROUP BY kind, status",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// Log the extraction outcome (one line per scan).
pub fn log_scan_summary(
    accepted: usize,
    superseded: usize,
    rejected: usize,
) {
    info!(
        module = "intelligence.knowledge_extractor",
        accepted,
        superseded,
        rejected,
        "extraction scan complete"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> Arc<DatabaseHost> {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-kstore-{}-{n}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(crate::core::shared_services::secrets::InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        ctx.database_host_slot.get().cloned().expect("host")
    }

    fn item(kind: &str, summary: &str, confidence: f64) -> KnowledgeItem {
        KnowledgeItem {
            kind: kind.to_string(),
            statement: summary.to_string(),
            evidence_message_ts: vec!["1760440500.000130".to_string()],
            confidence,
            quote_snippet: "quote".to_string(),
            owner_user_id: None,
        }
    }

    #[tokio::test]
    async fn insert_active_and_supersede_roundtrip() {
        let host = boot().await;
        let first = insert_item(
            &host, "T08ACME99", "C01PLAT01", "1760440500.000100",
            &item("decision", "stay on PG 16 through the Q4 freeze", 0.96),
            1_761_000_000_000, 1_761_010_000_000,
        )
        .expect("insert");

        let active = active_items(&host, "T08ACME99", "decision").expect("active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, first);
        assert!(active[0].valid_until_ms.is_none());

        // The bitemporal supersede: old row keeps valid_from, gains
        // valid_until + superseded_by.
        supersede_item(&host, first, 42, 1_761_020_000_000).expect("supersede");
        let active = active_items(&host, "T08ACME99", "decision").expect("active");
        assert!(active.is_empty(), "superseded rows leave the active set");
        let history = thread_history(&host, "T08ACME99", "C01PLAT01", "1760440500.000100")
            .expect("history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].valid_from_ms, 1_761_000_000_000);
        assert_eq!(history[0].valid_until_ms, Some(1_761_020_000_000));
        assert_eq!(history[0].superseded_by, Some(42));
        assert_eq!(count_all(&host).expect("count"), 1);
    }

    #[tokio::test]
    async fn kinds_partition_the_active_set() {
        let host = boot().await;
        insert_item(&host, "T08ACME99", "C01PLAT01", "1760440500.000100",
            &item("decision", "ship it", 0.9), 1, 1).expect("insert decision");
        insert_item(&host, "T08ACME99", "C01PLAT01", "1760440500.000100",
            &item("risk", "WAL regression", 0.91), 1, 1).expect("insert risk");
        assert_eq!(active_items(&host, "T08ACME99", "decision").expect("d").len(), 1);
        assert_eq!(active_items(&host, "T08ACME99", "risk").expect("r").len(), 1);
        assert_eq!(active_items(&host, "T08ACME99", "open_question").expect("q").len(), 0);
    }
}
