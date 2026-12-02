//! Search index rebuild + the double-confirmed data wipe (PSD 4.3
//! Tab 4, tasks.json `P6-01`).

use std::sync::Arc;

use tracing::info;

use crate::core::shared_services::database_host::DatabaseHost;
use crate::core::shared_services::secrets::{slack_xoxc_key, slack_xoxd_key, SecretStore, DB_MASTER_KEY, llm_api_key_key};

/// FTS5 external-content rebuild: one SQL command repopulates
/// `chunks_fts` from `chunks` through the indexer's own triggers.
pub fn rebuild_search_index(host: &Arc<DatabaseHost>) -> Result<i64, String> {
    let count = host
        .with_connection(|connection| {
            connection.execute("INSERT INTO chunks_fts(chunks_fts) VALUES('rebuild')", [])?;
            connection.query_row(
                "SELECT COUNT(*) FROM chunks_fts",
                [],
                |row| row.get::<_, i64>(0),
            )
        })
        .map_err(|err| err.to_string())?;
    info!(
        module = "workspace_ux.privacy_ops",
        count, "search index rebuilt"
    );
    Ok(count)
}

/// The confirmation phrase the UI requires (typed twice).
pub const WIPE_CONFIRMATION: &str = "ERASE ALL DATA";

/// What the wipe removed (tests + logs; the UI shows a summary).
#[derive(Debug, Clone, PartialEq)]
pub struct WipeReport {
    pub dropped_tables: usize,
    pub purged_keyring_keys: usize,
    pub deleted_files: Vec<String>,
}

/// Double-confirmed full data wipe + keyring purge (PSD 4.3 Tab 4):
///
/// 1. Guard: `confirmation` must equal [`WIPE_CONFIRMATION`] exactly —
///    the UI collects it twice before calling (backend single source
///    of truth for the phrase).
/// 2. Workspace-token keys are purged FIRST (the workspace ids come
///    from the live DB, so they must be read before the drop), along
///    with provider API keys and the master key.
/// 3. Every user table is dropped (the `sqlite_master` walk), then the
///    database files, vector index and model cache on disk.
pub async fn wipe_all_data(
    host: &Arc<DatabaseHost>,
    secrets: &Arc<dyn SecretStore>,
    data_dir: &std::path::Path,
    config_dir: &std::path::Path,
    confirmation: &str,
) -> Result<WipeReport, String> {
    if confirmation != WIPE_CONFIRMATION {
        return Err(format!(
            "wipe rejected: confirmation must be exactly {:?}",
            WIPE_CONFIRMATION
        ));
    }

    // Workspace + provider key inventory (BEFORE the drop).
    let mut keyring_keys: Vec<String> = Vec::new();
    if let Ok(workspace_ids) = host.with_connection(|connection| {
        let mut statement = connection.prepare("SELECT id FROM workspaces")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }) {
        for workspace_id in workspace_ids {
            keyring_keys.push(slack_xoxc_key(&workspace_id));
            keyring_keys.push(slack_xoxd_key(&workspace_id));
        }
    }
    keyring_keys.push(llm_api_key_key("openai"));
    keyring_keys.push(llm_api_key_key("ollama"));
    keyring_keys.push(DB_MASTER_KEY.to_string());
    keyring_keys.push(super::backup::BACKUP_KEY.to_string());
    keyring_keys.dedup();

    let mut purged = 0usize;
    for key in &keyring_keys {
        if secrets.delete(key).await.is_ok() {
            purged += 1;
        }
    }

    // Drop every user table (the schema walk skips sqlite_* internals).
    let dropped_tables = host
        .with_connection(|connection| {
            let names: Vec<String> = {
                let mut statement = connection.prepare(
                    "SELECT name FROM sqlite_master
                     WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                )?;
                let rows = statement
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                rows
            };
            for name in &names {
                connection
                    .execute(&format!("DROP TABLE IF EXISTS \"{name}\""), [])
                    .ok();
            }
            Ok(names.len())
        })
        .map_err(|err| err.to_string())?;

    // Physical artifacts (db, vector index, model cache, autostart
    // marker).
    let mut deleted_files = Vec::new();
    let candidates = [
        data_dir.join("memory.db"),
        data_dir.join("memory.db-wal"),
        data_dir.join("memory.db-shm"),
        data_dir.join("vectors.usearch"),
        config_dir.join("autostart.enabled"),
    ];
    for path in &candidates {
        if std::fs::remove_file(path).is_ok() {
            deleted_files.push(path.display().to_string());
        }
    }
    if std::fs::remove_dir_all(data_dir.join("models")).is_ok() {
        deleted_files.push(data_dir.join("models").display().to_string());
    }

    info!(
        module = "workspace_ux.privacy_ops",
        dropped_tables, purged, files = deleted_files.len(),
        "full data wipe complete"
    );
    Ok(WipeReport {
        dropped_tables,
        purged_keyring_keys: purged,
        deleted_files,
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

    async fn boot() -> (Arc<DatabaseHost>, Arc<dyn SecretStore>, std::path::PathBuf, std::path::PathBuf) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-wipe-{}-{n}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        (
            ctx.database_host_slot.get().cloned().expect("host"),
            ctx.secrets.clone(),
            ctx.paths.data_dir.clone(),
            ctx.paths.config_dir.clone(),
        )
    }

    fn wrong_confirmations() -> [&'static str; 3] {
        ["erase all data", "ERASE ALL DATA ", "", ]
    }

    #[tokio::test]
    async fn wipe_requires_the_exact_confirmation() {
        let (host, secrets, data_dir, config_dir) = boot().await;
        for confirmation in wrong_confirmations() {
            let error = wipe_all_data(&host, &secrets, &data_dir, &config_dir, confirmation)
                .await
                .expect_err("must reject");
            assert!(error.contains("WIPE_CONFIRMATION") || error.contains("ERASE ALL DATA"));
        }
        // Tables still intact after the rejections.
        let tables = host.with_connection(|connection| {
            connection.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
                [],
                |row| row.get::<_, i64>(0),
            )
        }).expect("count");
        assert!(tables > 0, "nothing dropped without the exact phrase");
    }

    #[tokio::test]
    async fn wipe_drops_tables_purges_keys_and_files() {
        let (host, secrets, data_dir, config_dir) = boot().await;
        // A stored token + provider key + an artifact on disk.
        secrets
            .set(&slack_xoxc_key("T08ACME99"), crate::core::shared_services::secrets::SecretValue::new("xoxc"))
            .await
            .expect("set token");
        host.with_connection(|connection| {
            connection.execute(
                "INSERT OR IGNORE INTO workspaces (id, name, team_url)
                 VALUES ('T08ACME99', 'Acme', 'https://acme.slack.com')",
                [],
            )?;
            connection.execute(
                "INSERT INTO messages (workspace_id, channel_id, ts, user_id, text, ingested_at)
                 VALUES ('T08ACME99', 'C1', '1760438400.000100', 'U01ALEX01', 'hello world', '0')",
                [],
            )?;
            Ok(())
        })
        .expect("seed");
        std::fs::write(data_dir.join("vectors.usearch"), b"index-bytes").expect("artifact");

        let report = wipe_all_data(
            &host, &secrets, &data_dir, &config_dir, WIPE_CONFIRMATION,
        )
        .await
        .expect("wipe");
        assert!(report.dropped_tables > 0);
        assert!(report.purged_keyring_keys >= 3);
        assert!(
            report
                .deleted_files
                .iter()
                .any(|path| path.ends_with("vectors.usearch")),
            "vector index deleted"
        );
        // The keyring key is gone.
        assert!(
            secrets
                .get(&slack_xoxc_key("T08ACME99"))
                .await
                .expect("get")
                .is_none()
        );
        // Every user table is gone.
        let remaining = host
            .with_connection(|connection| {
                connection.query_row(
                    "SELECT COUNT(*) FROM sqlite_master
                     WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
            })
            .expect("count");
        assert_eq!(remaining, 0, "all user tables dropped");
        // The physical db file is gone.
        assert!(!data_dir.join("memory.db").exists());
        assert!(!data_dir.join("vectors.usearch").exists());
    }

    #[tokio::test]
    async fn index_rebuild_repopulates_fts() {
        let (host, _secrets, _data, _config) = boot().await;
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO messages (workspace_id, channel_id, ts, user_id, text, ingested_at)
                 VALUES ('T08ACME99', 'C1', '1760438400.000100', 'U01ALEX01', 'kubernetes rollout stalled', '0')",
                [],
            )?;
            Ok(())
        })
        .expect("seed message");
        let before = host.with_connection(|connection| {
            connection.query_row("SELECT COUNT(*) FROM chunks_fts", [], |row| row.get::<_, i64>(0))
        }).expect("before");
        let count = rebuild_search_index(&host).expect("rebuild");
        let after = host.with_connection(|connection| {
            connection.query_row("SELECT COUNT(*) FROM chunks_fts", [], |row| row.get::<_, i64>(0))
        }).expect("after");
        assert!(after >= before, "rebuild repopulates");
        assert_eq!(after, count, "the reported count matches the table");
    }
}
