//! `search.reranker_qwen3` — Qwen3 reranker subfeature (PSD 6.2
//! subfeature 3, tasks.json `P4-01`).
//!
//! Scores the top-40 fused (RRF) retrieval candidates through the
//! in-process fastembed `Qwen/Qwen3-Reranker-0.6B` engine (behind the
//! [`backend::RerankBackend`] boundary), enforces the **hard 0.25
//! abstention threshold**, keeps the **top-K that fits the Memory Window
//! budget** (6,000 tokens, deterministic `chars/4` estimate), and
//! **re-sorts the survivors chronologically** (`start_ts_ms ASC`).
//! Exposed through the PSD 4.1 capability mechanism
//! (`shared::RerankerHandle`); the manager folds it into
//! `search_and_rank`, and removing the subfeature falls back to plain RRF
//! order (PSD 6.2 graceful degradation).

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::search::shared::RerankerHandle;

pub mod services;

use services::backend::{FastembedReranker, QWEN3_RERANKER_REPO, RerankBackend};
use services::reranker::RerankerService;

/// The Qwen3 reranker subfeature module.
pub struct RerankerQwen3Module {
    /// The real pipeline (built at `init`; tests swap the backend).
    service: Option<Arc<RerankerService>>,
}

impl RerankerQwen3Module {
    pub fn new() -> Self {
        Self { service: None }
    }

    /// Swap the engine (tests inject the deterministic backend).
    pub fn with_backend(self, backend: Box<dyn RerankBackend>) -> Self {
        if let Some(service) = self.service.as_ref() {
            service.replace_backend(backend);
        }
        self
    }

    /// The real pipeline (tests drive it directly).
    pub fn import_service(&self) -> Option<Arc<RerankerService>> {
        self.service.clone()
    }
}

impl Default for RerankerQwen3Module {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for RerankerQwen3Module {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SEARCH_RERANKER_QWEN3
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // re-ranking reads the chunks tables only
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        let model_dir = ctx
            .paths
            .data_dir
            .join("models")
            .join("qwen3-reranker-0.6b");
        self.service = Some(Arc::new(RerankerService::new(
            Arc::clone(&ctx.database_host_slot),
            Box::new(FastembedReranker::new(model_dir, QWEN3_RERANKER_REPO)),
        )));
        info!(
            module = self.manifest().id,
            "Qwen3 reranker initialized (lazy fastembed engine)"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Qwen3 reranker started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Qwen3 reranker stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Qwen3 reranker toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        // PSD 4.1 bridge: the manager downcasts this to `RerankerHandle`
        // (shared type — survives this subfeature's removal).
        self.service.as_ref().map(|service| {
            let rerank_service = Arc::clone(service);
            Arc::new(RerankerHandle {
                rerank: Arc::new(move |workspace_id, query, fused| {
                    let service = Arc::clone(&rerank_service);
                    let workspace_id = workspace_id.to_string();
                    let query = query.to_string();
                    Box::pin(async move {
                        service
                            .rerank(&workspace_id, &query, &fused)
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
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root(tag: &str) -> std::path::PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("slackmem-rerank-{tag}-{}-{n}", std::process::id()))
    }

    async fn boot(tag: &str) -> (ModuleContext, Arc<crate::core::shared_services::database_host::DatabaseHost>, crate::core::module_registry::ModuleRegistry, Arc<RerankerService>) {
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
        let service = Arc::new(RerankerService::new(
            Arc::clone(&ctx.database_host_slot),
            Box::new(services::backend::DeterministicReranker),
        ));
        (ctx, host, registry, service)
    }

    fn seed_chunks(host: &Arc<crate::core::shared_services::database_host::DatabaseHost>) {
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            // Four chunks; candidate 1 matches the test query EXACTLY.
            for (id, body, start) in [
                (1, "kubernetes rollout postmortem details", 1_761_000_200_000i64),
                (2, "design critique for onboarding flow", 1_761_000_000_000),
                (3, "incident bridge escalation runbook", 1_761_000_100_000),
                (4, "quarterly planning notes", 1_761_000_300_000),
            ] {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                        'Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera',
                        ?1, ?2, ?2, ?3, '0')",
                    rusqlite::params![body, start, format!("hash{id}")],
                )?;
            }
            Ok(())
        })
        .expect("seed chunks");
    }

    fn fused(ids: &[i64]) -> Vec<crate::features::search::shared::FusedHit> {
        ids.iter()
            .enumerate()
            .map(|(rank, id)| crate::features::search::shared::FusedHit {
                hit: crate::features::search::shared::SearchHit {
                    chunk_id: *id,
                    start_ts_ms: 0,
                },
                rrf_score: 1.0 / (60.0 + rank as f64),
            })
            .collect()
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = RerankerQwen3Module::new();
        assert_eq!(module.manifest().id, "search.reranker_qwen3");
        assert_eq!(module.manifest().parent, Some("search"));
        assert!(
            module.manifest().provides.contains(&"search.reranker"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(module.migrations().is_empty());
    }

    #[tokio::test]
    async fn rerank_enforces_threshold_and_chronological_order() {
        let (_ctx, host, mut registry, service) = boot("threshold").await;
        seed_chunks(&host);

        // Query equals candidate 1's full text (header + body): score 1.0.
        let query = "Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera\nkubernetes rollout postmortem details";
        let ranked = service
            .rerank("T08ACME99", query, &fused(&[1, 2, 3, 4]))
            .expect("rerank");
        assert_eq!(ranked.len(), 1, "unrelated candidates dropped below 0.25");
        assert_eq!(ranked[0].chunk_id, 1);
        assert!((ranked[0].score - 1.0).abs() < f32::EPSILON);

        // Chronological re-sort: make THREE exact matches with distinct
        // start_ts and verify ASC order regardless of fusion order.
        host.with_connection(|connection| {
            for (id, body, start) in [
                (5, "kubernetes rollout postmortem details", 1_761_000_900_000i64),
                (6, "kubernetes rollout postmortem details", 1_761_000_500_000),
                (7, "kubernetes rollout postmortem details", 1_761_000_700_000),
            ] {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                        'Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera',
                        ?1, ?2, ?2, ?3, '0')",
                    rusqlite::params![body, start, format!("hash{id}")],
                )?;
            }
            Ok(())
        })
        .expect("seed matches");
        let ranked = service
            .rerank("T08ACME99", query, &fused(&[5, 1, 6, 7]))
            .expect("rerank matches");
        assert_eq!(ranked.len(), 4, "all exact matches survive the threshold");
        let order: Vec<i64> = ranked.iter().map(|chunk| chunk.chunk_id).collect();
        assert_eq!(order, vec![1, 6, 7, 5], "chronological start_ts ASC");

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn memory_window_budget_caps_the_top_k() {
        let (ctx, host, mut registry, service) = boot("budget").await;
        // Six exact matches, each ~2,000 tokens (8,000 chars) — only three
        // fit the 6,000-token Memory Window.
        let body = "kubernetes rollout postmortem details ".repeat(220);
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            for id in 1..=6i64 {
                connection.execute(
                    "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                        start_ts_ms, end_ts_ms, content_hash, indexed_at)
                     VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                        'Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera',
                        ?1, ?2, ?2, ?3, '0')",
                    rusqlite::params![body, 1_761_000_000_000i64 + id * 100_000, format!("hash{id}")],
                )?;
            }
            Ok(())
        })
        .expect("seed big chunks");

        let query = format!(
            "Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera\n{body}"
        );
        let ranked = service
            .rerank("T08ACME99", &query, &fused(&[1, 2, 3, 4, 5, 6]))
            .expect("rerank");
        // Each candidate = header (77 chars) + body (8,360 chars) →
        // 2,110 tokens; 6,000 / 2,110 → exactly 2 fit.
        assert_eq!(ranked.len(), 2, "top-K fits the 6,000-token budget");
        let starts: Vec<i64> = ranked.iter().map(|chunk| chunk.start_ts_ms).collect();
        let mut sorted = starts.clone();
        sorted.sort_unstable();
        assert_eq!(starts, sorted, "survivors re-sorted chronologically");

        registry.stop_all().await;
        let _ = ctx.paths.data_dir.exists();
    }

    #[tokio::test]
    async fn capability_downcasts_and_reranks_through_the_handle() {
        let (ctx, host, mut registry, _service) = boot("capability").await;
        seed_chunks(&host);

        let mut module = RerankerQwen3Module::new();
        module.init(&ctx).await.expect("init");
        module = module.with_backend(Box::new(services::backend::DeterministicReranker));
        module.start(&ctx).await.expect("start");

        let capability = module.domain_capability().expect("handle present");
        let any: Arc<dyn std::any::Any + Send + Sync> = capability;
        let handle = any
            .downcast::<RerankerHandle>()
            .expect("downcast must recover the shared RerankerHandle");

        let query = "Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera\nkubernetes rollout postmortem details";
        let ranked = (handle.rerank)("T08ACME99", query, fused(&[1, 2, 3, 4]))
            .await
            .expect("rerank through handle");
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].chunk_id, 1);

        module.stop().await.expect("stop");
        registry.stop_all().await;
    }
}
