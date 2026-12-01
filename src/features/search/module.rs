//! `search` — retrieval feature manager (PSD 6.2, tasks.json `P3-02`).
//!
//! Orchestrates whichever retrieval subfeatures are present/enabled
//! (discovered via the `search.scorer` capability, PSD 4.1) and fuses
//! their best-first result lists with **Reciprocal Rank Fusion**
//! (`RRF(c) = Σ 1 / (60 + rank_s(c))`, ties broken chronologically by
//! `start_ts_ms ASC`). With only `search.fts5_lexical` attached, fusion
//! degenerates to that single BM25 list; when no scorer is attached
//! (removed/disabled) retrieval degrades gracefully to an empty result.

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};

use crate::core::shared_services::retrieval::{
    publish_search_and_rank, RankedChunkLite,
};
use super::shared::retriever::{publish_retriever, HybridRetriever, ScorerHandle};
use super::shared::{FusedHit, LexicalSearchHandle, RankedChunk, RerankerHandle};
use super::shared::VectorSearchHandle;

/// PSD 6.2 RRF constant.
pub const RRF_K: f64 = 60.0;

/// Retrieval failure surfaced to callers (explorer wiring, P3-03+).
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    /// A scorer's pipeline failed.
    #[error(transparent)]
    Pipeline(#[from] crate::core::module_registry::ModuleError),
}

/// The search feature manager.
pub struct SearchManager {
    children: ManagerCore,
}

impl SearchManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
        }
    }

    /// Collect every attached scorer child: modules advertising the
    /// `search.scorer` capability whose payload downcasts to the shared
    /// [`LexicalSearchHandle`].
    /// Collect every attached scorer as a shared retriever handle
    /// (capability discovery: `search.scorer` providers, PSD 4.1).
    fn scorer_handles(&self) -> Vec<ScorerHandle> {
        let mut handles = Vec::new();
        for module in self.children.children() {
            if !module.manifest().provides.contains(&"search.scorer") {
                continue;
            }
            let Some(capability) = module.domain_capability() else {
                continue;
            };
            let any: Arc<dyn std::any::Any + Send + Sync> = capability;
            // Arc downcast consumes — clone for the second probe.
            if let Ok(handle) = Arc::clone(&any).downcast::<LexicalSearchHandle>() {
                handles.push(ScorerHandle::Lexical((*handle).clone()));
            } else if let Ok(handle) = any.downcast::<VectorSearchHandle>() {
                handles.push(ScorerHandle::Vector((*handle).clone()));
            }
        }
        handles
    }

    /// The live hybrid retriever over the attached scorers (PSD 6.2).
    pub fn hybrid_retriever(&self) -> HybridRetriever {
        HybridRetriever::new(self.scorer_handles())
    }

    /// Run every active scorer IN PARALLEL and fuse the result lists via
    /// RRF (PSD 6.2). With no scorer attached this returns an empty list —
    /// graceful fallback instead of an error.
    pub async fn retrieve(
        &self,
        workspace_id: &str,
        raw_query: &str,
    ) -> Result<Vec<FusedHit>, SearchError> {
        self.hybrid_retriever()
            .retrieve(workspace_id, raw_query)
            .await
            .map_err(|err| {
                SearchError::Pipeline(crate::core::module_registry::ModuleError::Init(err))
            })
    }

    /// Discover the attached reranker child (`search.reranker` capability
    /// providers, PSD 4.1 downcast to the shared handle).
    fn reranker_handle(&self) -> Option<RerankerHandle> {
        for module in self.children.children() {
            if !module.manifest().provides.contains(&"search.reranker") {
                continue;
            }
            let Some(capability) = module.domain_capability() else {
                continue;
            };
            let any: Arc<dyn std::any::Any + Send + Sync> = capability;
            if let Ok(handle) = Arc::clone(&any).downcast::<RerankerHandle>() {
                return Some((*handle).clone());
            }
        }
        None
    }

    /// Full retrieval + re-ranking pipeline (PSD 6.2): parallel scorers →
    /// RRF fusion → Qwen3 rerank (0.25 abstention, Memory Window top-K,
    /// chronological re-sort). Without a reranker child the fused RRF
    /// order IS the final order (graceful fallback).
    pub async fn search_and_rank(
        &self,
        workspace_id: &str,
        raw_query: &str,
    ) -> Result<Vec<RankedChunk>, SearchError> {
        let fused = self.retrieve(workspace_id, raw_query).await?;
        match self.reranker_handle() {
            Some(handle) => match (handle.rerank)(workspace_id, raw_query, fused.clone()).await {
                Ok(ranked) => Ok(ranked),
                // Reranker errors degrade to fused RRF order (PSD 6.2).
                Err(_) => Ok(fused
                    .into_iter()
                    .map(|hit| RankedChunk {
                        chunk_id: hit.hit.chunk_id,
                        start_ts_ms: hit.hit.start_ts_ms,
                        score: hit.rrf_score as f32,
                    })
                    .collect()),
            },
            None => Ok(fused
                .into_iter()
                .map(|hit| RankedChunk {
                    chunk_id: hit.hit.chunk_id,
                    start_ts_ms: hit.hit.start_ts_ms,
                    score: hit.rrf_score as f32,
                })
                .collect()),
        }
    }
}

impl Default for SearchManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for SearchManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SEARCH
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // chunks_fts rides on the fts5_lexical subfeature
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(
            module = self.manifest().id,
            children = self.children().len(),
            "Search manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // PSD 4.1 down-flow publishes happen at START (children are fully
        // initialized by then — a snapshot at init would miss the scorer
        // handles, whose capability payloads only exist after their init):
        //  * the hybrid retriever for the explorer's widget factories,
        //  * the full search_and_rank pipeline through the CORE
        //    shared-services bridge so downstream features (qa) reach
        //    retrieval with NO cross-feature code imports (PSD 8.2).
        publish_retriever(Arc::new(self.hybrid_retriever()));
        let retriever = self.hybrid_retriever();
        let reranker = self.reranker_handle();
        publish_search_and_rank(Arc::new(move |workspace_id: &str, query: &str| {
            let retriever = retriever.clone();
            let reranker = reranker.clone();
            let workspace_id = workspace_id.to_string();
            let query = query.to_string();
            Box::pin(async move {
                let fused = retriever.retrieve(&workspace_id, &query).await?;
                let fallback = |fused: Vec<FusedHit>| {
                    fused
                        .into_iter()
                        .map(|hit| RankedChunkLite {
                            chunk_id: hit.hit.chunk_id,
                            start_ts_ms: hit.hit.start_ts_ms,
                            score: hit.rrf_score as f32,
                        })
                        .collect::<Vec<_>>()
                };
                match reranker {
                    Some(handle) => {
                        // A reranker ERROR (e.g. the ONNX engine not
                        // compiled) degrades to fused RRF order — PSD 6.2
                        // graceful fallback, never a hard failure.
                        match (handle.rerank)(&workspace_id, &query, fused.clone()).await {
                            Ok(ranked) => Ok(ranked
                                .into_iter()
                                .map(|chunk| RankedChunkLite {
                                    chunk_id: chunk.chunk_id,
                                    start_ts_ms: chunk.start_ts_ms,
                                    score: chunk.score,
                                })
                                .collect()),
                            Err(_) => Ok(fallback(fused)),
                        }
                    }
                    None => Ok(fallback(fused)),
                }
            })
        }));
        info!(module = self.manifest().id, "Search manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Search manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Search manager toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for SearchManager {
    fn attach_child(&mut self, child: Box<dyn FeatureModule>) -> Result<(), ModuleError> {
        self.children.attach(child)
    }

    fn children(&self) -> &[Box<dyn FeatureModule>] {
        self.children.children()
    }

    fn children_mut(&mut self) -> &mut [Box<dyn FeatureModule>] {
        self.children.children_mut()
    }

    fn active_children_with_capability(&self, cap: &str) -> Vec<&dyn FeatureModule> {
        self.children.active_children_with_capability(cap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::module_registry::DomainCapability;
    use crate::core::application::ApplicationManager;
    use crate::features::search::shared::retriever::HybridRetriever;
    use crate::features::search::shared::SearchHit;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-search-test-{}-{n}",
            std::process::id()
        ))
    }

    /// Test-only scorer child (canned best-first list) — proves the
    /// manager's discovery + fusion paths WITHOUT importing the removable
    /// fts5_lexical subfeature (PSD 8.2).
    struct FakeScorerModule {
        /// Each fake claims a DISTINCT module id (the manager dedups
        /// children by id) while advertising the same scorer capability.
        id: &'static str,
        hits: Vec<SearchHit>,
    }

    static FAKE_SCORER_A: ModuleManifest = fake_scorer_manifest("search.fake_a");
    static FAKE_SCORER_B: ModuleManifest = fake_scorer_manifest("search.fake_b");

    const fn fake_scorer_manifest(id: &'static str) -> ModuleManifest {
        ModuleManifest {
            id,
            name: "Fake Scorer",
            version: "1.0.0",
            kind: crate::core::module_registry::ModuleKind::Subfeature,
            parent: Some("search"),
            entry_struct: "FakeScorerModule",
            build_enabled: true,
            runtime_enabled_by_default: true,
            removable: true,
            mandatory_deps: &[],
            optional_deps: &[],
            provides: &["search.scorer"],
            ui_slots: &[],
        }
    }

    fn hit(chunk_id: i64, start_ts_ms: i64) -> SearchHit {
        SearchHit {
            chunk_id,
            start_ts_ms,
        }
    }

    #[async_trait::async_trait]
    impl FeatureModule for FakeScorerModule {
        fn manifest(&self) -> &'static ModuleManifest {
            match self.id {
                "search.fake_b" => &FAKE_SCORER_B,
                _ => &FAKE_SCORER_A,
            }
        }

        fn migrations(&self) -> Vec<ModuleMigration> {
            Vec::new()
        }

        async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
            Ok(())
        }

        async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
            Ok(())
        }

        async fn stop(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }

        async fn set_enabled(
            &mut self,
            _enabled: bool,
            _ctx: &ModuleContext,
        ) -> Result<(), ModuleError> {
            Ok(())
        }

        fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
            let hits = self.hits.clone();
            Some(Arc::new(LexicalSearchHandle {
                search: Arc::new(move |_workspace, _query| {
                    let hits = hits.clone();
                    Box::pin(async move { Ok(hits.clone()) })
                }),
            }))
        }
    }

    #[test]
    fn manifest_matches_generated_static() {
        let manager = SearchManager::new();
        assert_eq!(manager.manifest().id, "search");
        assert_eq!(manager.manifest().entry_struct, "SearchManager");
        assert!(
            manager.manifest().provides.contains(&"search.hybrid"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(manager.migrations().is_empty());
    }

    #[test]
    fn rrf_fusion_matches_the_psd_formula_with_chronological_ties() {
        // A = [c1, c2, c3], B = [c2, c4]:
        //   c2 = 1/60 + 1/61 = 0.03306 (top)
        //   c1 = 1/60 = 0.01667, c4 = 1/61 = 0.01639, c3 = 1/62 = 0.01613
        let lists = vec![
            vec![hit(1, 100), hit(2, 200), hit(3, 300)],
            vec![hit(2, 200), hit(4, 400)],
        ];
        let fused = HybridRetriever::fuse(lists);
        let order: Vec<i64> = fused.iter().map(|entry| entry.hit.chunk_id).collect();
        assert_eq!(order, vec![2, 1, 4, 3]);
        assert!((fused[0].rrf_score - (1.0 / 60.0 + 1.0 / 61.0)).abs() < 1e-12);
        assert!((fused[1].rrf_score - 1.0 / 60.0).abs() < 1e-12);
        assert!((fused[2].rrf_score - 1.0 / 61.0).abs() < 1e-12);
        assert!((fused[3].rrf_score - 1.0 / 62.0).abs() < 1e-12);
    }

    #[test]
    fn equal_rrf_scores_break_ties_chronologically() {
        // Both scorers rank c1 and c2 in mirrored order — identical RRF
        // sums — so the chronological `start_ts_ms ASC` tie-break decides.
        let lists = vec![
            vec![hit(1, 100), hit(2, 200)],
            vec![hit(2, 200), hit(1, 100)],
        ];
        let fused = HybridRetriever::fuse(lists);
        let order: Vec<i64> = fused.iter().map(|entry| entry.hit.chunk_id).collect();
        assert_eq!(order, vec![1, 2]);
        assert!((fused[0].rrf_score - fused[1].rrf_score).abs() < 1e-12);
    }

    #[tokio::test]
    async fn retrieve_fuses_all_attached_scorers() {
        let root = unique_root();
        let env = MockEnv::new(&[(
            "HOME",
            root.join("home").to_str().expect("utf8"),
        )]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();

        let mut hub = SearchManager::new();
        hub.init(&ctx).await.expect("init");

        let mut scorer_a = FakeScorerModule {
            id: "search.fake_a",
            hits: vec![hit(1, 100), hit(2, 200), hit(3, 300)],
        };
        let mut scorer_b = FakeScorerModule {
            id: "search.fake_b",
            hits: vec![hit(2, 200), hit(4, 400)],
        };
        scorer_a.init(&ctx).await.expect("scorer init");
        scorer_b.init(&ctx).await.expect("scorer init");
        hub.attach_child(Box::new(scorer_a)).expect("attach a");
        hub.attach_child(Box::new(scorer_b)).expect("attach b");

        let fused = hub
            .retrieve("T08ACME99", "kubernetes")
            .await
            .expect("retrieve");
        let order: Vec<i64> = fused.iter().map(|entry| entry.hit.chunk_id).collect();
        assert_eq!(order, vec![2, 1, 4, 3], "RRF across both scorers");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn retrieve_without_scorers_degrades_gracefully() {
        let root = unique_root();
        let env = MockEnv::new(&[(
            "HOME",
            root.join("home").to_str().expect("utf8"),
        )]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();

        let mut hub = SearchManager::new();
        hub.init(&ctx).await.expect("init");
        let fused = hub
            .retrieve("T08ACME99", "kubernetes")
            .await
            .expect("graceful empty result");
        assert!(fused.is_empty(), "no scorer -> empty, not an error");

        let _ = std::fs::remove_dir_all(&root);
    }
}
