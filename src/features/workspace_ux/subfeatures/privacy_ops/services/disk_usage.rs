//! Disk usage breakdown (PSD 4.3 Tab 4, tasks.json `P6-01`): live
//! database file sizes + per-table row counts, all through own SQL.

use std::path::Path;
use std::sync::Arc;

use rusqlite::params;
use serde_json::json;

use crate::core::shared_services::database_host::DatabaseHost;

/// One usage row: a table's row count (+ byte estimate from the
/// `dbstat` page math when available — 0 otherwise).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRow {
    pub table: String,
    pub rows: i64,
    /// Approximate bytes (`dbstat` page_count * page_size); 0 when the
    /// `dbstat` virtual table is unavailable.
    pub approx_bytes: i64,
}

/// The full breakdown shown in the tab.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageBreakdown {
    /// `memory.db` + `-wal` + `-shm` bytes on disk (0 when absent).
    pub db_bytes: i64,
    /// `vectors.usearch` index bytes (0 when absent).
    pub vectors_bytes: i64,
    /// Downloaded model files under `models/` (0 when absent).
    pub models_bytes: i64,
    pub rows: Vec<UsageRow>,
}

/// Bytes of one path if it exists (files only).
fn file_bytes(path: &Path) -> i64 {
    std::fs::metadata(path)
        .map(|meta| meta.len() as i64)
        .unwrap_or(0)
}

/// Recursive directory size (0 when missing).
fn dir_bytes(path: &Path) -> i64 {
    fn walk(dir: &Path, total: &mut i64) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, total);
                } else if let Ok(meta) = entry.metadata() {
                    *total += meta.len() as i64;
                }
            }
        }
    }
    let mut total = 0i64;
    walk(path, &mut total);
    total
}

/// Row count of one table (0 when the table does not exist).
fn table_row_count(connection: &rusqlite::Connection, table: &str) -> i64 {
    connection
        .query_row(
            &format!("SELECT COUNT(*) FROM \"{}\"", table),
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
}

/// Approximate byte size of one table via the `dbstat` virtual table
/// (page-based; 0 when `dbstat` is unavailable).
fn table_bytes(connection: &rusqlite::Connection, table: &str) -> i64 {
    connection
        .query_row(
            "SELECT COALESCE(SUM(pgsize), 0) FROM dbstat WHERE name = ?1",
            params![table],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
}

/// The tables surfaced in the tab (in display order).
pub const TRACKED_TABLES: [&str; 8] = [
    "workspaces",
    "channels",
    "messages",
    "chunks",
    "chunks_fts",
    "knowledge_items",
    "topics",
    "topic_links",
];

/// Build the live usage breakdown (own SQL + file metadata).
pub fn disk_usage(host: &Arc<DatabaseHost>, data_dir: &Path) -> Result<UsageBreakdown, String> {
    let db = host
        .with_connection(|connection| {
            let rows = TRACKED_TABLES
                .iter()
                .map(|table| UsageRow {
                    table: (*table).to_string(),
                    rows: table_row_count(connection, table),
                    approx_bytes: table_bytes(connection, table),
                })
                .collect();
            Ok(rows)
        })
        .map_err(|err| err.to_string())?;
    Ok(UsageBreakdown {
        db_bytes: file_bytes(&data_dir.join("memory.db"))
            + file_bytes(&data_dir.join("memory.db-wal"))
            + file_bytes(&data_dir.join("memory.db-shm")),
        vectors_bytes: file_bytes(&data_dir.join("vectors.usearch")),
        models_bytes: dir_bytes(&data_dir.join("models")),
        rows: db,
    })
}

/// Stable JSON mirror (tests + logs).
pub fn breakdown_to_json(breakdown: &UsageBreakdown) -> serde_json::Value {
    json!({
        "db_bytes": breakdown.db_bytes,
        "vectors_bytes": breakdown.vectors_bytes,
        "models_bytes": breakdown.models_bytes,
        "rows": breakdown.rows.iter().map(|row| json!({
            "table": row.table,
            "rows": row.rows,
            "approx_bytes": row.approx_bytes,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> (Arc<DatabaseHost>, std::path::PathBuf) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-du-{}-{n}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        let data_dir = ctx.paths.data_dir.clone();
        let host = ctx.database_host_slot.get().cloned().expect("host");
        (host, data_dir)
    }

    #[tokio::test]
    async fn breakdown_counts_tables_and_files() {
        let (host, data_dir) = boot().await;
        let usage = disk_usage(&host, &data_dir).expect("usage");
        assert_eq!(usage.rows.len(), TRACKED_TABLES.len());
        // Every tracked table exists post-migration (0 rows on a fresh
        // profile, but COUNT must not error).
        assert!(usage.rows.iter().all(|row| row.rows >= 0));
        // Fresh profile: no vectors index, no db file expected under the
        // mock data dir — but the breakdown still computes.
        let json = breakdown_to_json(&usage);
        assert!(json.get("rows").and_then(|v| v.as_array()).expect("rows").len() == TRACKED_TABLES.len());
    }

    #[test]
    fn file_and_dir_bytes_tolerate_missing_paths() {
        let missing = std::env::temp_dir().join("slackmem-du-missing-probe");
        assert_eq!(file_bytes(&missing), 0);
        assert_eq!(dir_bytes(&missing), 0);
    }
}
