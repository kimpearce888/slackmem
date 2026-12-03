//! `indexing.chunker` — Thread-Atomic Chunker subfeature (PSD 6.2 shared
//! layer, tasks.json `P3-01`).
//!
//! Turns persisted channel messages into searchable chunks: threads
//! atomically (≤1800 tokens; mega-threads as 1,550-token windows with
//! 250-token overlap and the parent pinned on every sub-chunk), channel
//! traffic by 15-minute silence windows (≤1500 tokens), standardized
//! metadata headers, SHA-256 `content_hash`, and edit/delete invalidation
//! via the `chunk_messages` mapping. Exposes the pipeline through the
//! PSD 4.1 capability mechanism (`shared::ChunkerHandle`).

use std::sync::Arc;

use tracing::{info, warn};

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::indexing::shared::ChunkerHandle;

pub mod services;

/// The Thread-Atomic Chunker subfeature module.
pub struct ChunkerModule {
    /// The real pipeline (built at `init` once the host slot is captured).
    service: Option<services::ChunkerService>,
}

impl ChunkerModule {
    pub fn new() -> Self {
        Self { service: None }
    }

    /// The real pipeline (tests drive it directly; the manager reaches the
    /// same pipeline through the capability handle).
    pub fn import_service(&self) -> Option<services::ChunkerService> {
        self.service.clone()
    }
}

impl Default for ChunkerModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for ChunkerModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_INDEXING_CHUNKER
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // the chunks schema rides on the indexing manager
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.service = Some(services::ChunkerService::new(Arc::clone(
            &ctx.database_host_slot,
        )));
        info!(
            module = self.manifest().id,
            "Thread-atomic chunker initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Thread-atomic chunker started");
        // P1-5: reconcile chunks with the messages table — historical state
        // (replies ingested before the ingest-event fix, chunks lost to an
        // interrupted write) must not starve search, evidence and timelines
        // forever. The database host is provisioned asynchronously by another
        // module, so wait for it (bounded) in a background task; best effort.
        if let Some(service) = self.service.as_ref() {
            let service = service.clone();
            tokio::spawn(async move {
                for _ in 0..90 {
                    if service.host().is_ok() {
                        match service.catch_up_stale_channels() {
                            Ok(reindexed) if !reindexed.is_empty() => {
                                for (workspace_id, channel_id) in &reindexed {
                                    info!(
                                        workspace_id = %workspace_id,
                                        channel_id = %channel_id,
                                        "catch-up reindexed channel chunks"
                                    );
                                }
                            }
                            Ok(_) => {}
                            Err(error) => warn!(error = %error, "chunk catch-up skipped"),
                        }
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                warn!("chunk catch-up skipped: database host never provisioned");
            });
        }
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Thread-atomic chunker stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Thread-atomic chunker toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        // PSD 4.1 bridge: the indexing manager downcasts this to
        // `ChunkerHandle` (shared type — survives this subfeature's
        // removal) and drives indexing/invalidation through it.
        self.service.as_ref().map(|service| {
            let index_service = service.clone();
            let mutation_service = service.clone();
            Arc::new(ChunkerHandle {
                index_channel: Arc::new(move |workspace_id, channel_id| {
                    let service = index_service.clone();
                    let workspace_id = workspace_id.to_string();
                    let channel_id = channel_id.to_string();
                    Box::pin(async move {
                        service
                            .index_channel(&workspace_id, &channel_id)
                            .map_err(|err| err.to_string())
                    })
                }),
                handle_mutation: Arc::new(move |workspace_id, rowid, is_deleted| {
                    let service = mutation_service.clone();
                    let workspace_id = workspace_id.to_string();
                    Box::pin(async move {
                        service
                            .handle_mutation(&workspace_id, rowid, is_deleted)
                            .map_err(|err| err.to_string())
                    })
                }),
            }) as Arc<dyn DomainCapability>
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::shared_services::paths::MockEnv;

    #[test]
    fn manifest_matches_generated_static() {
        let module = ChunkerModule::new();
        assert_eq!(module.manifest().id, "indexing.chunker");
        assert_eq!(module.manifest().parent, Some("indexing"));
        assert_eq!(module.manifest().entry_struct, "ChunkerModule");
        assert!(
            module.manifest().provides.contains(&"indexing.chunker"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(module.migrations().is_empty());
        // The chunks schema rides on the indexing manager.
        let schema = crate::features::indexing::shared::schema::CHUNKS_SCHEMA_V1;
        assert_eq!(schema.version, 1);
        assert!(schema.sql.contains("CREATE TABLE IF NOT EXISTS chunks"));
        assert!(
            schema.sql.contains("chunk_messages"),
            "invalidation mapping table rides the same migration"
        );
    }

    #[tokio::test]
    async fn index_channel_chunks_hash_dedup_and_mutation_purge() {
        use crate::core::application::{run_database_migrations, ApplicationManager};

        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-chunker-e2e-{}-{n}",
            std::process::id()
        ));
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
        run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations fill the host slot + apply the chunks schema");

        // Seed channel data through the collection schema (the chunker
        // reads via its OWN SQL — no cross-feature import).
        let host = ctx.database_host_slot.get().cloned().expect("host");
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            connection.execute(
                "INSERT INTO users (id, name, updated_at) VALUES ('U01ALEX01', 'alex.rivera', '0')",
                [],
            )?;
            // Two silence-window groups: t0, t0+600s, then t0+3600s.
            for (index, (secs, text)) in [
                (1760440500u64, "first window"),
                (1760440501, "second in window"),
                (1760444100, "after the gap"),
            ]
            .iter()
            .enumerate()
            {
                connection.execute(
                    "INSERT INTO messages (workspace_id, channel_id, ts, user_id, text, ingested_at)
                     VALUES ('T08ACME99', 'C01PLAT01', ?1, 'U01ALEX01', ?2, '0')",
                    rusqlite::params![format!("{secs}.{index:06}"), text],
                )?;
            }
            Ok(())
        })
        .expect("seed");

        let mut module = ChunkerModule::new();
        module.init(&ctx).await.expect("init");
        let service = module.import_service().expect("service");
        let chunk_ids = service
            .index_channel("T08ACME99", "C01PLAT01")
            .expect("index");
        assert_eq!(chunk_ids.len(), 2, "silence gap splits into two chunks");

        // Hash + mapping invariants.
        host.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT content_hash FROM chunks ORDER BY start_ts_ms",
            )?;
            let hashes = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(hashes.len(), 2);
            assert!(hashes.iter().all(|hash| hash.len() == 64), "SHA-256 hex");
            let mappings: i64 = connection
                .query_row("SELECT COUNT(*) FROM chunk_messages", [], |row| row.get(0))
                .expect("mappings");
            assert_eq!(mappings, 3, "every message mapped exactly once");
            Ok(())
        })
        .expect("hash assertions");

        // Edit invalidation: mutate the first window's message -> purge +
        // re-chunk restores the two-chunk set with no orphaned mappings.
        let rowid: i64 = host
            .with_connection(|connection| {
                Ok(connection.query_row(
                    "SELECT rowid FROM messages WHERE ts = '1760440500.000000'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .expect("rowid");
        let touched = service
            .handle_mutation("T08ACME99", rowid, false)
            .expect("mutation");
        assert_eq!(touched.len(), 2, "re-chunk restored the set");
        host.with_connection(|connection| {
            let orphan_mappings: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM chunk_messages
                     WHERE chunk_id NOT IN (SELECT id FROM chunks)",
                    [],
                    |row| row.get(0),
                )
                .expect("orphans");
            assert_eq!(orphan_mappings, 0, "no orphaned mappings after purge");
            let chunks: i64 = connection
                .query_row("SELECT COUNT(*) FROM chunks", [], |row| row.get(0))
                .expect("chunks");
            assert_eq!(chunks, 2);
            Ok(())
        })
        .expect("mutation assertions");

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn init_builds_the_service_and_capability() {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-chunker-module-{}-{n}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager = crate::core::application::ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(crate::core::shared_services::secrets::InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();

        let mut module = ChunkerModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");
        // The capability handle is present and downcasts to the shared
        // ChunkerHandle (PSD 4.1 bridge).
        let capability = module.domain_capability().expect("handle present");
        let any: Arc<dyn std::any::Any + Send + Sync> = capability;
        assert!(
            any.downcast::<ChunkerHandle>().is_ok(),
            "downcast must recover the shared ChunkerHandle"
        );
        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }
}
