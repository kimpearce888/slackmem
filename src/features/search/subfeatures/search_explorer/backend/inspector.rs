//! Thread data loading for the Search view and Inspector Drawer (PSD 6.2,
//! tasks.json `P3-04`).
//!
//! Own-SQL reads through the core DatabaseHost (PSD 8.2: no cross-feature
//! code imports) — chunk rows for result cards, and the full chunk series
//! of one thread for the drawer.

use std::sync::Arc;

use rusqlite::params_from_iter;
use rusqlite::types::Value;

use crate::core::shared_services::database_host::DatabaseHost;

/// One chunk rendered as a card (Search result row / drawer card).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkSummary {
    pub id: i64,
    pub workspace_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub kind: String,
    pub thread_ts: Option<String>,
    pub header: String,
    pub body: String,
    pub start_ts_ms: i64,
}

/// Load chunk summaries by id, preserving the caller's order (the hybrid
/// retriever's fused ranking).
pub fn load_chunk_summaries(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    chunk_ids: &[i64],
) -> Result<Vec<ChunkSummary>, String> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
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
            "SELECT c.id, c.workspace_id, c.channel_id, c.kind, c.thread_ts,
                    c.header, c.body, c.start_ts_ms, COALESCE(ch.name, '')
             FROM chunks c
             LEFT JOIN channels ch ON ch.workspace_id = c.workspace_id AND ch.id = c.channel_id
             WHERE c.id IN ({placeholders}) AND c.workspace_id = ?{}",
            chunk_ids.len() + 1
        ))?;
        let mut rows = statement
            .query_map(params_from_iter(values.iter()), |row| {
                Ok(ChunkSummary {
                    id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    channel_id: row.get(2)?,
                    kind: row.get(3)?,
                    thread_ts: row.get(4)?,
                    header: row.get(5)?,
                    body: row.get(6)?,
                    start_ts_ms: row.get(7)?,
                    channel_name: row.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        // Restore the fused ranking order (SQL IN has no order contract).
        let position: std::collections::HashMap<i64, usize> = chunk_ids
            .iter()
            .enumerate()
            .map(|(rank, id)| (*id, rank))
            .collect();
        rows.sort_by_key(|chunk| position.get(&chunk.id).copied().unwrap_or(usize::MAX));
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// Load every chunk of one thread, oldest first (drawer payload).
pub fn load_thread_chunks(
    host: &Arc<DatabaseHost>,
    workspace_id: &str,
    channel_id: &str,
    thread_ts: &str,
) -> Result<Vec<ChunkSummary>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT c.id, c.workspace_id, c.channel_id, c.kind, c.thread_ts,
                    c.header, c.body, c.start_ts_ms, COALESCE(ch.name, '')
             FROM chunks c
             LEFT JOIN channels ch ON ch.workspace_id = c.workspace_id AND ch.id = c.channel_id
             WHERE c.workspace_id = ?1 AND c.channel_id = ?2 AND c.thread_ts = ?3
             ORDER BY c.start_ts_ms, c.id",
        )?;
        let rows = statement
            .query_map(
                params_from_iter([
                    Value::Text(workspace_id.to_string()),
                    Value::Text(channel_id.to_string()),
                    Value::Text(thread_ts.to_string()),
                ]),
                |row| {
                    Ok(ChunkSummary {
                        id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        channel_id: row.get(2)?,
                        kind: row.get(3)?,
                        thread_ts: row.get(4)?,
                        header: row.get(5)?,
                        body: row.get(6)?,
                        start_ts_ms: row.get(7)?,
                        channel_name: row.get(8)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// The single workspace (this build is single-workspace; the Search view
/// needs its id for retrieval + deep links).
pub fn default_workspace(host: &Arc<DatabaseHost>) -> Option<String> {
    host.with_connection(|connection| {
        match connection.query_row(crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL, [], |row| {
            row.get::<_, String>(0)
        }) {
            Ok(id) => Ok(Some(id)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(err),
        }
    })
    .map_err(|err| err.to_string())
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> (Arc<DatabaseHost>, crate::core::module_registry::ModuleRegistry) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-explorer-{}-{n}", std::process::id()));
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
        (ctx.database_host_slot.get().cloned().expect("host"), registry)
    }

    fn seed(host: &Arc<DatabaseHost>) {
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO workspaces (id, name) VALUES ('T08ACME99', 'Acme')",
                [],
            )?;
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            for (id, thread_ts, body, start) in [
                (1, Some("1760440500.000100"), "thread root chunk", 1_761_000_000_000i64),
                (2, Some("1760440500.000100"), "thread window two", 1_761_000_100_000),
                (3, None, "standalone channel chunk", 1_761_000_200_000),
            ] {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'thread', ?1,
                        'Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera',
                        ?2, ?3, ?3, ?4, '0')",
                    rusqlite::params![thread_ts, body, start, format!("hash{id}")],
                )?;
            }
            Ok(())
        })
        .expect("seed");
    }

    #[tokio::test]
    async fn chunk_summaries_preserve_the_fused_ranking_order() {
        let (host, mut registry) = boot().await;
        seed(&host);
        // Query order 3, 1 — summaries must come back 3, 1 (not SQL order).
        let summaries = load_chunk_summaries(&host, "T08ACME99", &[3, 1]).expect("load");
        assert_eq!(summaries.iter().map(|chunk| chunk.id).collect::<Vec<_>>(), vec![3, 1]);
        assert_eq!(summaries[1].channel_name, "eng-platform");
        registry.stop_all().await;
    }

    #[tokio::test]
    async fn thread_chunks_load_oldest_first_for_one_thread_only() {
        let (host, mut registry) = boot().await;
        seed(&host);
        let chunks =
            load_thread_chunks(&host, "T08ACME99", "C01PLAT01", "1760440500.000100").expect("load");
        assert_eq!(chunks.iter().map(|chunk| chunk.id).collect::<Vec<_>>(), vec![1, 2]);
        // The standalone chunk (no thread_ts) is excluded.
        let standalone = load_thread_chunks(&host, "T08ACME99", "C01PLAT01", "").expect("load");
        assert!(standalone.is_empty());
        registry.stop_all().await;
    }

    #[tokio::test]
    async fn default_workspace_reads_the_collection_table() {
        let (host, mut registry) = boot().await;
        seed(&host);
        assert_eq!(default_workspace(&host).as_deref(), Some("T08ACME99"));
        registry.stop_all().await;
    }
}
