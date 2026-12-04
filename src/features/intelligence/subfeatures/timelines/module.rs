//! `intelligence.timelines` — topic clustering + the GTK4 Timelines
//! subfeature (PSD 7, tasks.json `P5-04`).
//!
//! Owns the `topics` / `topic_links` tables and the clustering worker:
//! knowledge items (the feature-level store) → deterministic greedy
//! centroid clustering (cosine > 0.55, feature-level embeddings) →
//! persisted topics with full citation links. Contributes the
//! **Timelines** primary-nav page: chronological project milestones
//! with superseded-decision trails (`→ superseded by …`) and Evidence
//! citation jumps to the Thread Inspector Drawer. No sibling-subfeature
//! imports (PSD 8.2) — everything flows through feature-level `shared`.

use std::sync::Arc;

use tracing::info;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::intelligence::shared::embedding::LocalHashEmbedder;
use frontend::{build_timelines, TimelinesState};

pub mod backend;
pub mod frontend;
pub mod services;

/// The Timelines subfeature module.
pub struct TimelinesModule {
    /// Composition-root DatabaseHost slot (resolved LAZILY).
    database_host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// Shared factory state (captured at `init`).
    state: Option<Arc<TimelinesState>>,
}

impl TimelinesModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            state: None,
        }
    }
}

impl Default for TimelinesModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for TimelinesModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_INTELLIGENCE_TIMELINES
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        vec![ModuleMigration {
            version: 1,
            sql: services::store::MIGRATION_SQL,
        }]
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        self.state = Some(Arc::new(TimelinesState {
            commands: ctx.commands.clone(),
            host_slot: Arc::clone(&ctx.database_host_slot),
        }));
        info!(module = self.manifest().id, "timelines initialized");
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // P1-10: the clustering pass used to run exactly once at start —
        // always BEFORE the extraction worker had produced any cards, so a
        // fresh install showed "No topics yet" forever. The store is
        // derived data and the pass is an idempotent rebuild, so run it in
        // a background task on a fixed tick instead: first pass as soon as
        // the database host is provisioned (bounded wait), then re-cluster
        // every 60s so later extraction/import batches land in timelines.
        let host_slot = Arc::clone(&self.database_host_slot);
        tokio::spawn(async move {
            // Bounded wait for the asynchronously provisioned host.
            let mut host = None;
            for _ in 0..90 {
                if let Some(candidate) = host_slot.get().cloned() {
                    host = Some(candidate);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let Some(host) = host else {
                info!(
                    module = "intelligence.timelines",
                    "clustering pass skipped: database host never provisioned"
                );
                return;
            };
            loop {
                let workspace = host
                    .with_connection(|connection| {
                        match connection.query_row(crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL, [], |row| {
                            row.get::<_, String>(0)
                        }) {
                            Ok(id) => Ok(Some(id)),
                            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                            Err(err) => Err(err),
                        }
                    })
                    .ok()
                    .flatten();
                if let Some(workspace) = workspace {
                    match services::worker::cluster_workspace(
                        &host,
                        &LocalHashEmbedder,
                        &workspace,
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as i64)
                            .unwrap_or(0),
                    ) {
                        Ok((topics, links)) => info!(
                            module = "intelligence.timelines",
                            topics, links, "clustering pass complete"
                        ),
                        Err(error) => info!(
                            module = "intelligence.timelines",
                            %error, "clustering pass skipped"
                        ),
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        });
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "timelines stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "timelines toggled");
        Ok(())
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        if let Some(state) = self.state.clone() {
            let view_state = Arc::clone(&state);
            slots.register(UiSlotContribution::live(
                UiSlot::NavPrimary,
                self.manifest().id,
                "Timelines",
                None,
                std::rc::Rc::new(move || build_timelines(&view_state)),
            ));
        } else {
            // Bookkeeping-only claim when init never ran (removal probes).
            slots.register(UiSlotContribution {
                slot: UiSlot::NavPrimary,
                module_id: self.manifest().id,
                title: "Timelines",
                detail: None,
                widget: None,
            });
        }
        info!(
            module = self.manifest().id,
            "Timelines registered in the primary nav"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::gui_shell::ShellPlan;
    use crate::core::application::ui_slots::UiSlotRegistry;
    use crate::core::application::ApplicationManager;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use crate::features::intelligence::shared::embedding::LocalHashEmbedder;
    use crate::features::intelligence::shared::knowledge_store::{
        insert_item, KnowledgeItem,
    };
    use backend::view_model::build_timeline;
    use services::store::{load_topic_links, load_topics};
    use services::worker::cluster_workspace;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn item(statement: &str) -> KnowledgeItem {
        KnowledgeItem {
            kind: "decision".to_string(),
            statement: statement.to_string(),
            evidence_message_ts: vec!["1760440500.000130".to_string()],
            confidence: 0.93,
            quote_snippet: "let's stay on Postgres 16".to_string(),
            owner_user_id: Some("U01ALEX01".to_string()),
        }
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = TimelinesModule::new();
        assert_eq!(module.manifest().id, "intelligence.timelines");
        assert_eq!(module.manifest().parent, Some("intelligence"));
        assert!(
            module.manifest().provides.contains(&"intelligence.timelines"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.migrations().len(), 1);
        assert!(module.migrations()[0].sql.contains("CREATE TABLE IF NOT EXISTS topics"));
        assert!(module.migrations()[0].sql.contains("CREATE TABLE IF NOT EXISTS topic_links"));
    }

    #[tokio::test]
    async fn end_to_end_cluster_persist_and_timeline() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-tl-e2e-{}-{n}",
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
        registry.start_all(&ctx).await.expect("modules start");
        crate::core::application::run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations");
        let host = ctx.database_host_slot.get().cloned().expect("host");

        // Seed: two related decisions (one superseding the other) + one
        // unrelated decision.
        let first = insert_item(&host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("stay on postgres 16 through the q4 freeze"), 1_761_000_000_000, 1)
            .expect("insert 1");
        let second = insert_item(&host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("postgres 16 remains through the q4 freeze window"), 1_761_010_000_000, 1)
            .expect("insert 2");
        crate::features::intelligence::shared::knowledge_store::supersede_item(
            &host, first, second, 1_761_010_000_000,
        )
        .expect("supersede");
        insert_item(&host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("the mobile nav design review moves to thursday"), 1_761_020_000_000, 1)
            .expect("insert 3");

        // Cluster pass (the worker the module drives at start).
        let (topics, links) =
            cluster_workspace(&host, &LocalHashEmbedder, "T08ACME99", 1_761_050_000_000)
                .expect("cluster");
        assert_eq!((topics, links), (2, 3));

        // The timeline build over the persisted data.
        let stored = load_topics(&host, "T08ACME99").expect("topics");
        let links_by_topic: Vec<(i64, _)> = stored
            .iter()
            .map(|topic| {
                (
                    topic.id,
                    load_topic_links(&host, "T08ACME99", topic.id).expect("links"),
                )
            })
            .collect();
        let sections = build_timeline(&stored, &links_by_topic);
        assert_eq!(sections.len(), 2);
        let postgres = sections
            .iter()
            .find(|section| section.milestones.len() == 2)
            .expect("postgres section");
        // Chronological + the superseded trail.
        assert!(postgres.milestones[0].is_superseded);
        assert_eq!(
            postgres.milestones[0].superseded_by_statement.as_deref(),
            Some("postgres 16 remains through the q4 freeze window")
        );
        assert!(postgres.milestones[0].citation_label.contains("1760438400.000100"));
        assert!(!postgres.milestones[1].is_superseded);

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn ui_contribution_fills_the_nav_slot() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-tl-ui-{}-{n}",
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

        let mut module = TimelinesModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");

        let mut ledger = UiSlotRegistry::new();
        module.register_ui(&mut ledger);
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1, "the Timelines primary-nav page");
        assert_eq!(plan.nav[0].module_id, "intelligence.timelines");
        assert_eq!(plan.nav[0].title, "Timelines");
        assert!(plan.nav[0].widget.is_some(), "live widget factory");

        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn start_without_workspace_is_graceful() {
        // A boot with no synced workspace: the start pass must not fail.
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-tl-empty-{}-{n}",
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

        let mut module = TimelinesModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start without workspace");
        module.stop().await.expect("stop");
        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
