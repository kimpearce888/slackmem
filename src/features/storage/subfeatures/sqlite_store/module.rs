//! `storage.sqlite_store` — SQLCipher SQLite DatabaseHost subfeature
//! (PSD 4.4, tasks.json `P2-01`).
//!
//! Opens `$XDG_DATA_HOME/slackmem/memory.db` with the PSD pragma set (WAL,
//! `synchronous = NORMAL`, `mmap_size = 268435456`, `cache_size = -64000`)
//! under the AES-256 SQLCipher key from the Secret Service (`db_master_key`,
//! PSD 5.3 — 32 CSPRNG bytes as 64 hex chars, generated on first run). The
//! host executes versioned migrations contributed by active modules via the
//! composition root (`core::application::run_database_migrations`, PSD 4.4)
//! and exposes itself to that layer through the PSD 4.1 capability
//! mechanism (`DatabaseHostHandle`).

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};

pub mod services;

use self::services::{DatabaseHost, ensure_master_key};

/// The SQLCipher SQLite store subfeature module.
pub struct SqliteStoreModule {
    /// Shared DatabaseHost exposed to the composition root through the PSD
    /// 4.1 capability handle. Built at `init` from the resolved paths.
    host: Option<Arc<DatabaseHost>>,
}

impl SqliteStoreModule {
    pub fn new() -> Self {
        Self { host: None }
    }

    /// The active host (present after `init`).
    pub fn host(&self) -> Option<Arc<DatabaseHost>> {
        self.host.clone()
    }
}

impl Default for SqliteStoreModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for SqliteStoreModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_STORAGE_SQLITE_STORE
    }

    /// The module-owned baseline (the `schema_migrations` bookkeeping table
    /// with its composite lookup index). Also applied directly at open; the
    /// runner re-checks idempotently.
    fn migrations(&self) -> Vec<ModuleMigration> {
        vec![services::BASELINE_MIGRATION]
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        // PSD 5.3: 64-hex master key from the Secret Service (generated on
        // first run). A malformed stored key fails boot loudly rather than
        // silently re-keying an existing database.
        let master_key = ensure_master_key(ctx.secrets.as_ref(), &ctx.paths.data_dir)
            .await
            .map_err(|err| ModuleError::Init(err.to_string()))?;

        let host = DatabaseHost::open(&ctx.paths.database_path, &master_key)
            .map_err(|err| ModuleError::Init(err.to_string()))?;
        let journal_mode = host.journal_mode().unwrap_or_else(|_| "unknown".into());
        let fts5 = host.fts5_available();

        info!(
            module = self.manifest().id,
            database = %ctx.paths.database_path.display(),
            %journal_mode,
            fts5_available = fts5,
            "SQLCipher DatabaseHost opened"
        );
        if !fts5 {
            tracing::warn!(
                module = self.manifest().id,
                "FTS5 module missing from the bundled SQLite; lexical search \
                 (PSD 6.6.1) will not function"
            );
        }
        self.host = Some(Arc::new(host));
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "SQLCipher store started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        // Dropping the last Arc closes the rusqlite connection, which
        // checkpoints and removes the -wal/-shm side files. Skipping this
        // (e.g. abrupt process exit) leaves an uncheckpointed WAL whose
        // replay must be recovered on the next boot.
        if let Some(host) = self.host.take() {
            drop(host);
            info!(
                module = self.manifest().id,
                "SQLCipher store stopped (connection checkpointed and closed)"
            );
        } else {
            info!(module = self.manifest().id, "SQLCipher store stopped");
        }
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "SQLCipher store toggled");
        Ok(())
    }

    /// PSD 4.1 capability hand-off: the composition root downcasts this to
    /// `DatabaseHostHandle` and drives the cross-module migration run.
    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        Some(Arc::new(services::DatabaseHostHandle(
            self.host.clone()?,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-storage-test-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = SqliteStoreModule::new();
        assert_eq!(module.manifest().id, "storage.sqlite_store");
        assert_eq!(module.manifest().parent, Some("storage"));
        assert_eq!(module.manifest().entry_struct, "SqliteStoreModule");
        assert!(module.manifest().provides.contains(&"storage.sqlite"));
        // The module owns the baseline migration (PSD 4.4 bookkeeping).
        assert_eq!(module.migrations().len(), 1);
        assert_eq!(module.migrations()[0].version, 1);
        assert!(module.migrations()[0].sql.contains("schema_migrations"));
    }

    #[tokio::test]
    async fn init_opens_encrypted_database_at_resolved_path() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap succeeds");
        let ctx = manager.module_context();

        let mut module = SqliteStoreModule::new();
        module.init(&ctx).await.expect("init");
        let host = module.host().expect("host present");
        assert_eq!(host.journal_mode().expect("wal"), "wal");
        assert!(host.fts5_available());
        module.stop().await.expect("stop");

        // The database file exists and is NOT plaintext SQLite.
        let header = std::fs::read(&ctx.paths.database_path).expect("db file");
        assert_ne!(&header[..16], b"SQLite format 3\x00");

        // The generated master key landed in the (in-memory) Secret Service.
        let stored = ctx
            .secrets
            .get(crate::core::shared_services::secrets::DB_MASTER_KEY)
            .await
            .expect("secret lookup")
            .expect("key stored");
        assert_eq!(stored.expose().len(), 64);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn composition_root_runs_tree_migrations_idempotently() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap succeeds");
        let ctx = manager.module_context();

        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        registry.start_all(&ctx).await.expect("modules start");

        // PSD 4.4: the composition root collects every active module's
        // migrations in topological order and applies them via the host
        // discovered through the storage subtree's capability handle. The
        // storage baseline was ALREADY applied during `init` (the host
        // opens with it); the collection schema is NEW here — this run
        // applies exactly the NEW schemas (P2-02 collection tables +
        // P3-01 indexing chunks schema + P3-02 chunks_fts virtual table +
        // P5-02 knowledge_items bitemporal schema).
        let applied_first =
            run_database_migrations(&registry, &ctx).await.expect("migrations run");
        assert_eq!(
            applied_first, 6,
            "collection + indexing + fts + knowledge_items v1/v2 + topics apply once here"
        );

        let applied_again =
            run_database_migrations(&registry, &ctx).await.expect("second run");
        assert_eq!(applied_again, 0, "idempotent re-run across the whole tree");

        // The bookkeeping table records the storage baseline.
        let host = registry
            .walk()
            .iter()
            .find(|module| module.manifest().id == "storage.sqlite_store")
            .and_then(|module| module.domain_capability())
            .map(|capability| {
                let any: Arc<dyn std::any::Any + Send + Sync> = capability;
                any.downcast::<services::DatabaseHostHandle>().expect("host handle")
            })
            .expect("storage exposes the DatabaseHost");
        let recorded: i64 = host
            .0
            .with_connection(|connection| {
                connection.query_row(
                    "SELECT COUNT(*) FROM schema_migrations
                     WHERE module_id = 'storage.sqlite_store' AND version = 1",
                    [],
                    |row| row.get(0),
                )
            })
            .expect("baseline recorded");
        assert_eq!(recorded, 1);

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
