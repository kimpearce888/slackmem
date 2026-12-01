//! `search.fts5_lexical` — FTS5 lexical retrieval subfeature (PSD 6.2
//! subfeature 1, tasks.json `P3-02`).
//!
//! Owns the `chunks_fts` virtual table (external content over `chunks`,
//! **porter unicode61** tokenizer) and the **synchronous sync triggers**
//! that keep the index in lockstep with chunk inserts/updates/deletes.
//! Exposes **synchronous BM25 Top-50 retrieval** with structured
//! pre-filtering through the PSD 4.1 capability mechanism
//! (`shared::LexicalSearchHandle`).

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::search::shared::LexicalSearchHandle;

pub mod services;

/// The FTS5 lexical retrieval subfeature module.
pub struct Fts5LexicalModule {
    /// The real scorer (built at `init` once the host slot is captured).
    service: Option<services::fts::FtsService>,
}

impl Fts5LexicalModule {
    pub fn new() -> Self {
        Self { service: None }
    }

    /// The real scorer (tests drive it directly; the manager reaches the
    /// same scorer through the capability handle).
    pub fn import_service(&self) -> Option<services::fts::FtsService> {
        self.service.clone()
    }
}

impl Default for Fts5LexicalModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for Fts5LexicalModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SEARCH_FTS5_LEXICAL
    }

    /// The subfeature owns `chunks_fts` + its sync triggers (PSD 6.2).
    fn migrations(&self) -> Vec<ModuleMigration> {
        vec![services::fts::FTS_SCHEMA_V1]
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.service = Some(services::fts::FtsService::new(
            ctx.database_host_slot.get().cloned(),
        ));
        info!(
            module = self.manifest().id,
            "FTS5 lexical retrieval initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "FTS5 lexical retrieval started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "FTS5 lexical retrieval stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "FTS5 lexical retrieval toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        // PSD 4.1 bridge: the search manager downcasts this to
        // `LexicalSearchHandle` (shared type — survives this subfeature's
        // removal) and folds the scorer into the RRF fusion.
        self.service.as_ref().map(|service| {
            let search_service = service.clone();
            Arc::new(LexicalSearchHandle {
                search: Arc::new(move |workspace_id, raw_query| {
                    let service = search_service.clone();
                    let workspace_id = workspace_id.to_string();
                    let raw_query = raw_query.to_string();
                    Box::pin(async move {
                        service
                            .search(&workspace_id, &raw_query)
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
    use crate::features::search::shared::SearchHit;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;

    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn unique_root(tag: &str) -> std::path::PathBuf {
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::env::temp_dir().join(format!("slackmem-fts-{tag}-{}-{n}", std::process::id()))
    }

    async fn boot(tag: &str) -> (crate::core::module_registry::ModuleContext, Arc<crate::core::shared_services::database_host::DatabaseHost>, crate::core::module_registry::ModuleRegistry) {
        let root = unique_root(tag);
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
            .expect("migrations fill the host slot + apply chunks + chunks_fts schemas");
        let host = ctx.database_host_slot.get().cloned().expect("host");
        (ctx, host, registry)
    }

    /// Seed two channels, two users, three chunks (direct `chunks` inserts
    /// — the sync triggers index them), plus the message→chunk mapping the
    /// `@user` pre-filter resolves through.
    fn seed_channel_data(host: &Arc<crate::core::shared_services::database_host::DatabaseHost>) -> (i64, i64, i64) {
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C02DESIGN', 'design-critique')",
                [],
            )?;
            connection.execute(
                "INSERT INTO users (id, name, updated_at) VALUES ('U01ALEX01', 'alex.rivera', '0')",
                [],
            )?;
            connection.execute(
                "INSERT INTO users (id, name, updated_at) VALUES ('U02SARAH2', 'sarah.chen', '0')",
                [],
            )?;
            // Chunk 1: eng-platform, day 2025-10-14, alex.
            connection.execute(
                "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                    start_ts_ms, end_ts_ms, content_hash, indexed_at)
                 VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                    'Channel: #eng-platform | Date: 2025-10-14 | Participants: @alex.rivera',
                    'kubernetes rollout postmortem details',
                    1760440500000, 1760440500000, 'hash1', '0')",
                [],
            )?;
            // Chunk 2: design-critique, day 2025-10-15.
            connection.execute(
                "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                    start_ts_ms, end_ts_ms, content_hash, indexed_at)
                 VALUES ('T08ACME99', 'C02DESIGN', 'channel', NULL,
                    'Channel: #design-critique | Date: 2025-10-15 | Participants: @alex.rivera',
                    'design critique for onboarding flow',
                    1760526900000, 1760526900000, 'hash2', '0')",
                [],
            )?;
            // Chunk 3: eng-platform, day 2025-10-16, sarah.
            connection.execute(
                "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                    start_ts_ms, end_ts_ms, content_hash, indexed_at)
                 VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                    'Channel: #eng-platform | Date: 2025-10-16 | Participants: @sarah.chen',
                    'kubernetes networking deep dive',
                    1760613300000, 1760613300000, 'hash3', '0')",
                [],
            )?;
            // Message mapping for the @user pre-filter (exact resolution
            // through chunk_messages -> messages -> users).
            connection.execute(
                "INSERT INTO messages (workspace_id, channel_id, ts, user_id, text, ingested_at)
                 VALUES ('T08ACME99', 'C01PLAT01', '1760440500.000100', 'U01ALEX01', 'kubernetes rollout postmortem details', '0')",
                [],
            )?;
            connection.execute(
                "INSERT INTO messages (workspace_id, channel_id, ts, user_id, text, ingested_at)
                 VALUES ('T08ACME99', 'C01PLAT01', '1760613300000.000300', 'U02SARAH2', 'kubernetes networking deep dive', '0')",
                [],
            )?;
            connection.execute(
                "INSERT INTO chunk_messages (chunk_id, message_ts) VALUES (1, '1760440500.000100')",
                [],
            )?;
            connection.execute(
                "INSERT INTO chunk_messages (chunk_id, message_ts) VALUES (3, '1760613300000.000300')",
                [],
            )?;
            Ok(())
        })
        .expect("seed");
        (1, 2, 3)
    }

    fn ids(hits: &[SearchHit]) -> Vec<i64> {
        hits.iter().map(|hit| hit.chunk_id).collect()
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = Fts5LexicalModule::new();
        assert_eq!(module.manifest().id, "search.fts5_lexical");
        assert_eq!(module.manifest().parent, Some("search"));
        assert!(
            module.manifest().provides.contains(&"search.scorer"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        // The subfeature owns the FTS5 schema (PSD 6.2 subfeature 1).
        let migrations = module.migrations();
        assert_eq!(migrations.len(), 1);
        assert!(migrations[0].sql.contains("CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts"));
        assert!(migrations[0].sql.contains("porter unicode61"));
        assert!(migrations[0].sql.contains("AFTER INSERT ON chunks"));
        assert!(migrations[0].sql.contains("AFTER DELETE ON chunks"));
    }

    #[tokio::test]
    async fn bm25_finds_terms_and_porter_stems() {
        let (ctx, host, mut registry) = boot("bm25").await;
        seed_channel_data(&host);

        let mut module = Fts5LexicalModule::new();
        module.init(&ctx).await.expect("init");
        let service = module.import_service().expect("service");

        let hits = service.search("T08ACME99", "kubernetes").expect("search");
        let found = ids(&hits);
        assert_eq!(found.len(), 2, "both kubernetes chunks match");
        assert!(found.contains(&1) && found.contains(&3));

        // Porter unicode61: "designs" stems to the same stem as "design".
        let hits = service.search("T08ACME99", "designs").expect("porter");
        assert_eq!(ids(&hits), vec![2], "porter stemming matches inflections");

        // Unknown terms match nothing (no error).
        let hits = service.search("T08ACME99", "quantumrevamp").expect("none");
        assert!(hits.is_empty());

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn structured_prefilters_narrow_bm25_results() {
        let (ctx, host, mut registry) = boot("prefilters").await;
        seed_channel_data(&host);

        let mut module = Fts5LexicalModule::new();
        module.init(&ctx).await.expect("init");
        let service = module.import_service().expect("service");

        // #channel: exact name match via the channels table.
        let hits = service
            .search("T08ACME99", "#eng-platform kubernetes")
            .expect("channel filter");
        assert_eq!(ids(&hits), vec![1, 3], "eng-platform chunks only");
        let hits = service
            .search("T08ACME99", "#design-critique onboarding")
            .expect("design filter");
        assert_eq!(ids(&hits), vec![2]);

        // @user: resolved exactly through chunk_messages -> messages -> users.
        let hits = service
            .search("T08ACME99", "@sarah.chen kubernetes")
            .expect("user filter");
        assert_eq!(ids(&hits), vec![3], "sarah's chunk only");
        let hits = service
            .search("T08ACME99", "@alex.rivera kubernetes")
            .expect("alex filter");
        assert_eq!(ids(&hits), vec![1]);

        // from:/to: bounds (chunk ts windows overlap the bound).
        let hits = service
            .search("T08ACME99", "kubernetes from:2025-10-15")
            .expect("from bound");
        assert_eq!(ids(&hits), vec![3], "only the later chunk");
        let hits = service
            .search("T08ACME99", "kubernetes from:2025-10-14 to:2025-10-14")
            .expect("window bound");
        assert_eq!(ids(&hits), vec![1], "only the day-bound chunk");

        // Filters without free text return an empty list (BM25 has no terms).
        let hits = service.search("T08ACME99", "#eng-platform").expect("no text");
        assert!(hits.is_empty());

        // A different workspace sees nothing (row scoping).
        let hits = service.search("T08OTHER99", "kubernetes").expect("scoped");
        assert!(hits.is_empty());

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn sync_triggers_track_chunk_lifecycle() {
        let (ctx, host, mut registry) = boot("triggers").await;
        seed_channel_data(&host);

        let mut module = Fts5LexicalModule::new();
        module.init(&ctx).await.expect("init");
        let service = module.import_service().expect("service");

        // DELETE trigger: removing a chunk drops it from retrieval.
        host.with_connection(|connection| {
            connection.execute("DELETE FROM chunks WHERE id = 3", [])?;
            Ok(())
        })
        .expect("delete chunk 3");
        let hits = service.search("T08ACME99", "kubernetes").expect("after delete");
        assert_eq!(ids(&hits), vec![1], "networking chunk gone from the index");

        // UPDATE trigger: rewriting a chunk body reindexes it.
        host.with_connection(|connection| {
            connection.execute(
                "UPDATE chunks SET body = 'quantumrevamp scheduling' WHERE id = 1",
                [],
            )?;
            Ok(())
        })
        .expect("update chunk 1");
        let hits = service.search("T08ACME99", "kubernetes").expect("after update");
        assert!(ids(&hits).is_empty(), "old body no longer matches");
        let hits = service
            .search("T08ACME99", "quantumrevamp")
            .expect("new body indexed");
        assert_eq!(ids(&hits), vec![1], "updated body searchable");

        // INSERT trigger: new chunks are searchable immediately. (SQLite
        // reuses freed rowids, so resolve the fresh id from the insert.)
        let fresh_id: i64 = host
            .with_connection(|connection| {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                        'Channel: #eng-platform | Date: 2025-10-17 | Participants: @alex.rivera',
                        'incident bridge escalation runbook',
                        1760699700000, 1760699700000, 'hash4', '0')",
                    [],
                )?;
                Ok(connection.last_insert_rowid())
            })
            .expect("insert fresh chunk");
        let hits = service.search("T08ACME99", "escalation").expect("after insert");
        assert_eq!(ids(&hits), vec![fresh_id], "fresh chunk searchable synchronously");

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn init_builds_the_service_and_capability() {
        let (ctx, _host, mut registry) = boot("capability").await;
        let mut module = Fts5LexicalModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");
        let capability = module.domain_capability().expect("handle present");
        let any: Arc<dyn std::any::Any + Send + Sync> = capability;
        assert!(
            any.downcast::<LexicalSearchHandle>().is_ok(),
            "downcast must recover the shared LexicalSearchHandle"
        );
        module.stop().await.expect("stop");
        registry.stop_all().await;
    }
}
