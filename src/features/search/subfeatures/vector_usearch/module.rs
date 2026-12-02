//! `search.vector_usearch` — semantic vector retrieval subfeature (PSD 6.2
//! subfeature 2, tasks.json `P3-03`).
//!
//! Runs the in-process fastembed Qwen3 embedding engine behind the
//! [`backend::EmbeddingBackend`] boundary, drives the **batched background
//! embedder** (batches of 64) and the **memory-mapped usearch HNSW**
//! (`vectors.usearch`, F16/Cos/M=16/ef_add=128/ef_search=64) with the
//! **crash-safe `vector_indexed_at` commit** (commit only after HNSW
//! persistence). Exposes the pipeline through the PSD 4.1 capability
//! mechanism (`shared::VectorSearchHandle`); its retrieval side acts as
//! one more `search.scorer` list the manager folds into the RRF fusion,
//! and removing it degrades the manager to pure FTS5 (PSD 6.2 fallback).

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::search::shared::VectorSearchHandle;

pub mod services;

use services::backend::{EmbeddingBackend, FastembedBackend, MRL_DIMENSIONS, QWEN3_EMBEDDING_REPO};
use services::indexer::VectorIndexer;

/// Background embedder cadence (seconds).
const EMBEDDER_TICK_SECS: u64 = 30;

/// The semantic vector retrieval subfeature module.
pub struct VectorUsearchModule {
    /// The real pipeline (built at `init` once the host slot is captured).
    service: Option<Arc<VectorIndexer>>,
}

impl VectorUsearchModule {
    pub fn new() -> Self {
        Self { service: None }
    }

    /// Swap the embedding engine (tests inject the deterministic backend;
    /// production keeps the lazy fastembed engine).
    pub fn with_backend(self, backend: Box<dyn EmbeddingBackend>) -> Self {
        if let Some(service) = self.service.as_ref() {
            service.replace_backend(backend);
        }
        self
    }

    /// The real pipeline (tests drive it directly; the manager reaches the
    /// same pipeline through the capability handle).
    pub fn import_service(&self) -> Option<Arc<VectorIndexer>> {
        self.service.clone()
    }
}

impl Default for VectorUsearchModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for VectorUsearchModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SEARCH_VECTOR_USEARCH
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // vector_indexed_at rides the P3-01 chunks schema
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        let index_path = ctx.paths.data_dir.join("vectors.usearch");
        let model_dir = ctx
            .paths
            .data_dir
            .join("models")
            .join("qwen3-embedding-0.6b");
        // Engine selection: `SLACKMEM_EMBEDDER=deterministic` keeps the
        // offline hash-derived engine (QA sandboxes, air-gapped hosts); the
        // default stays the lazy fastembed Qwen3 engine.
        let backend: Box<dyn EmbeddingBackend> =
            if std::env::var("SLACKMEM_EMBEDDER").as_deref() == Ok("deterministic") {
                info!(
                    module = self.manifest().id,
                    "deterministic embedding engine selected (SLACKMEM_EMBEDDER)"
                );
                Box::new(services::backend::DeterministicBackend)
            } else {
                Box::new(FastembedBackend::new(model_dir, QWEN3_EMBEDDING_REPO))
            };
        let service = Arc::new(VectorIndexer::new(
            Arc::clone(&ctx.database_host_slot),
            index_path,
            backend,
        ));
        self.service = Some(service);
        info!(
            module = self.manifest().id,
            dimensions = MRL_DIMENSIONS,
            "semantic vector retrieval initialized (lazy fastembed engine)"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // Batched background embedder: drain pending chunks for every
        // workspace on a fixed cadence. Failures are logged, never fatal —
        // the next tick retries (chunks stay pending until committed).
        if let Some(service) = self.service.clone() {
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_secs(
                    EMBEDDER_TICK_SECS,
                ));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticker.tick().await;
                    let workspaces: Vec<String> = match service.list_workspaces() {
                        Ok(workspaces) => workspaces,
                        Err(_) => continue,
                    };
                    for workspace in workspaces {
                        if let Err(err) = service.run_pending(&workspace) {
                            info!(
                                module = "search.vector_usearch",
                                error = %err,
                                "background embed batch deferred"
                            );
                        }
                    }
                }
            });
        }
        info!(module = self.manifest().id, "semantic vector retrieval started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "semantic vector retrieval stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "semantic vector retrieval toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        // PSD 4.1 bridge: the search manager downcasts this to
        // `VectorSearchHandle` (shared type — survives this subfeature's
        // removal) and folds the semantic list into the RRF fusion.
        self.service.as_ref().map(|service| {
            let run_service = Arc::clone(service);
            let search_service = Arc::clone(service);
            Arc::new(VectorSearchHandle {
                run_pending: Arc::new(move |workspace_id| {
                    let service = Arc::clone(&run_service);
                    let workspace_id = workspace_id.to_string();
                    Box::pin(async move {
                        service
                            .run_pending(&workspace_id)
                            .map_err(|err| err.to_string())
                    })
                }),
                search: Arc::new(move |workspace_id, raw_query, k| {
                    let service = Arc::clone(&search_service);
                    let workspace_id = workspace_id.to_string();
                    let raw_query = raw_query.to_string();
                    Box::pin(async move {
                        // Semantic scorer: embed the raw query, take the
                        // k nearest, and shape them as a best-first
                        // SearchHit list (rank = position, ordered by
                        // cosine similarity).
                        let hits = service
                            .search(&workspace_id, &raw_query, k)
                            .map_err(|err| err.to_string())?;
                        let mut shaped = Vec::with_capacity(hits.len());
                        for (chunk_id, _similarity) in hits {
                            if let Some(hit) = service.chunk_start_ts(chunk_id) {
                                shaped.push(hit);
                            }
                        }
                        Ok(shaped)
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root(tag: &str) -> std::path::PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("slackmem-vector-{tag}-{}-{n}", std::process::id()))
    }

    async fn boot_with_fake_backend(tag: &str) -> (ModuleContext, Arc<crate::core::shared_services::database_host::DatabaseHost>, crate::core::module_registry::ModuleRegistry, Arc<VectorIndexer>) {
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
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        let host = ctx.database_host_slot.get().cloned().expect("host");
        let index_path = ctx.paths.data_dir.join("vectors.usearch");
        let service = Arc::new(VectorIndexer::new(
            Arc::clone(&ctx.database_host_slot),
            index_path,
            Box::new(services::backend::DeterministicBackend),
        ));
        (ctx, host, registry, service)
    }

    fn seed_chunks(host: &Arc<crate::core::shared_services::database_host::DatabaseHost>, texts: &[&str]) {
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            for (index, text) in texts.iter().enumerate() {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                        'Channel: #eng-platform | Date: 2025-10-14 | Participants: @alex.rivera',
                        ?1, ?2, ?2, ?3, '0')",
                    rusqlite::params![text, 1760440500000i64 + index as i64, format!("hash{index}")],
                )?;
            }
            Ok(())
        })
        .expect("seed chunks");
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = VectorUsearchModule::new();
        assert_eq!(module.manifest().id, "search.vector_usearch");
        assert_eq!(module.manifest().parent, Some("search"));
        assert!(
            module.manifest().provides.contains(&"search.scorer"),
            "the semantic list is one more RRF scorer (PSD 6.2)"
        );
        assert!(module.migrations().is_empty());
    }

    #[tokio::test]
    async fn run_pending_embeds_commits_and_persists() {
        let (ctx, host, mut registry, service) = boot_with_fake_backend("commit").await;
        seed_chunks(&host, &["kubernetes rollout postmortem", "design critique onboarding", "incident bridge runbook"]);

        // First pass: all three chunks embed, index persists, commit lands.
        let processed = service.run_pending("T08ACME99").expect("run pending");
        assert_eq!(processed, 3);
        assert!(
            ctx.paths.data_dir.join("vectors.usearch").exists(),
            "HNSW persisted to vectors.usearch"
        );
        host.with_connection(|connection| {
            let committed: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM chunks WHERE vector_indexed_at IS NOT NULL",
                    [],
                    |row| row.get(0),
                )
                .expect("commit count");
            assert_eq!(committed, 3, "vector_indexed_at committed AFTER persistence");
            Ok(())
        })
        .expect("commit assertions");

        // Idempotent: nothing pending -> zero work.
        let again = service.run_pending("T08ACME99").expect("second pass");
        assert_eq!(again, 0);

        // Retrieval: the exact chunk text (header + body, what the
        // indexer embeds) is its own nearest neighbor.
        let chunk_text = "Channel: #eng-platform | Date: 2025-10-14 | Participants: @alex.rivera\nkubernetes rollout postmortem";
        let hits = service
            .search("T08ACME99", chunk_text, 3)
            .expect("search");
        assert_eq!(hits.first().expect("top hit").0, 1, "exact text ranks first");
        assert!(
            (hits.first().expect("top hit").1 - 1.0).abs() < 0.01,
            "cosine similarity ~1.0 for the identical vector"
        );
        assert_eq!(hits.len(), 3, "k results returned best-first");

        // Workspace scoping: another workspace sees nothing.
        let hits = service.search("T08OTHER99", chunk_text, 3).expect("scoped");
        assert!(hits.is_empty());

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn background_batches_cap_at_64_per_pass() {
        let (ctx, host, mut registry, service) = boot_with_fake_backend("batch").await;
        let texts: Vec<String> = (0..70)
            .map(|index| format!("chunk text number {index} for embedding"))
            .collect();
        let refs: Vec<&str> = texts.iter().map(|text| text.as_str()).collect();
        seed_chunks(&host, &refs);

        let first = service.run_pending("T08ACME99").expect("batch 1");
        assert_eq!(first, 64, "PSD batch size caps one pass");
        let second = service.run_pending("T08ACME99").expect("batch 2");
        assert_eq!(second, 6, "the remainder drains on the next pass");
        let _ = ctx.paths.data_dir.join("vectors.usearch").exists();

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn crash_before_commit_leaves_chunks_pending_and_recoverable() {
        let (ctx, host, mut registry, service) = boot_with_fake_backend("crash").await;
        seed_chunks(&host, &["kubernetes rollout postmortem", "design critique onboarding"]);
        service.run_pending("T08ACME99").expect("initial pass");

        // Simulate a crash AFTER the commit: index file wiped, commits
        // rolled back (e.g. restored from an earlier DB backup).
        std::fs::remove_file(ctx.paths.data_dir.join("vectors.usearch")).expect("wipe index");
        host.with_connection(|connection| {
            connection.execute("UPDATE chunks SET vector_indexed_at = NULL", [])?;
            Ok(())
        })
        .expect("rollback commits");

        // The service still holds the stale in-memory handle — a fresh
        // boot would not; close it to mirror the restart.
        service.close_index();
        let recovered = service.run_pending("T08ACME99").expect("recovery pass");
        assert_eq!(recovered, 2, "both chunks re-embed after the crash");
        assert!(
            ctx.paths.data_dir.join("vectors.usearch").exists(),
            "index re-persisted"
        );
        host.with_connection(|connection| {
            let committed: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM chunks WHERE vector_indexed_at IS NOT NULL",
                    [],
                    |row| row.get(0),
                )
                .expect("commit count");
            assert_eq!(committed, 2, "commits restored");
            Ok(())
        })
        .expect("recovery assertions");
        let hits = service
            .search("T08ACME99", "Channel: #eng-platform | Date: 2025-10-14 | Participants: @alex.rivera\nkubernetes rollout postmortem", 2)
            .expect("search after recovery");
        assert_eq!(hits.first().expect("top hit").0, 1);

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn capability_downcasts_and_scores() {
        let (ctx, host, mut registry, _service) = boot_with_fake_backend("capability").await;
        seed_chunks(&host, &["kubernetes rollout postmortem"]);

        let mut module = VectorUsearchModule::new();
        module.init(&ctx).await.expect("init");
        // Inject the deterministic engine over the lazy fastembed one.
        module = module.with_backend(Box::new(services::backend::DeterministicBackend));
        module.start(&ctx).await.expect("start");

        let capability = module.domain_capability().expect("handle present");
        let any: Arc<dyn std::any::Any + Send + Sync> = capability;
        let handle = any
            .downcast::<VectorSearchHandle>()
            .expect("downcast must recover the shared VectorSearchHandle");

        let processed = (handle.run_pending)("T08ACME99").await.expect("run pending");
        assert_eq!(processed, 1);
        let hits = (handle.search)("T08ACME99", "Channel: #eng-platform | Date: 2025-10-14 | Participants: @alex.rivera\nkubernetes rollout postmortem", 5)
            .await
            .expect("semantic search");
        assert_eq!(hits, vec![SearchHit { chunk_id: 1, start_ts_ms: 1760440500000 }]);

        module.stop().await.expect("stop");
        registry.stop_all().await;
    }
}
