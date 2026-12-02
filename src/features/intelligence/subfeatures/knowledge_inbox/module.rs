//! `intelligence.knowledge_inbox` — the GTK4 Knowledge Inbox subfeature
//! (PSD 6.x, tasks.json `P5-03`).
//!
//! Contributes the **Knowledge Inbox** primary-nav page: filterable
//! knowledge cards (Decisions / Action Items / Risks / Open Questions)
//! with open-item counts, an `Assigned to Me` filter, Resolve / Dismiss
//! lifecycle actions, and an Evidence button that opens the Thread
//! Inspector Drawer at the item's thread (the evidence quote jump).
//! Reads/writes the extractor's `knowledge_items` store via its own SQL
//! through the core DatabaseHost (PSD 8.2 — no cross-feature imports).

use std::sync::Arc;

use tracing::info;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use frontend::{build_knowledge_inbox, InboxState};

pub mod backend;
pub mod frontend;

/// The Knowledge Inbox subfeature module.
pub struct KnowledgeInboxModule {
    /// Shared factory state (captured at `init`; the shell invokes the
    /// factories later on the GTK main thread).
    state: Option<Arc<InboxState>>,
}

impl KnowledgeInboxModule {
    pub fn new() -> Self {
        Self { state: None }
    }
}

impl Default for KnowledgeInboxModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for KnowledgeInboxModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_INTELLIGENCE_KNOWLEDGE_INBOX
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // the store belongs to the extractor subfeature
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.state = Some(Arc::new(InboxState {
            commands: ctx.commands.clone(),
            host_slot: Arc::clone(&ctx.database_host_slot),
        }));
        info!(module = self.manifest().id, "knowledge inbox initialized");
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "knowledge inbox started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "knowledge inbox stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "knowledge inbox toggled");
        Ok(())
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        if let Some(state) = self.state.clone() {
            let view_state = Arc::clone(&state);
            slots.register(UiSlotContribution::live(
                UiSlot::NavPrimary,
                self.manifest().id,
                "Inbox",
                None,
                std::rc::Rc::new(move || build_knowledge_inbox(&view_state)),
            ));
        } else {
            // Bookkeeping-only claim when init never ran (removal probes).
            slots.register(UiSlotContribution {
                slot: UiSlot::NavPrimary,
                module_id: self.manifest().id,
                title: "Inbox",
                detail: None,
                widget: None,
            });
        }
        info!(
            module = self.manifest().id,
            "Knowledge Inbox registered in the primary nav"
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
    use crate::features::intelligence::shared::knowledge_store::{
        insert_item, set_item_status, STATUS_DISMISSED, STATUS_RESOLVED,
    };
    use backend::view_model::{build_cards, kind_counts, InboxFilter};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn item(kind: &str, summary: &str, owner: Option<&str>) -> crate::features::intelligence::shared::knowledge_store::KnowledgeItem {
        crate::features::intelligence::shared::knowledge_store::KnowledgeItem {
            kind: kind.to_string(),
            statement: summary.to_string(),
            evidence_message_ts: vec!["1760440500.000130".to_string()],
            confidence: 0.9,
            quote_snippet: "quote".to_string(),
            owner_user_id: owner.map(str::to_string),
        }
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = KnowledgeInboxModule::new();
        assert_eq!(module.manifest().id, "intelligence.knowledge_inbox");
        assert_eq!(module.manifest().parent, Some("intelligence"));
        assert!(
            module.manifest().provides.contains(&"intelligence.knowledge_inbox"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(module.migrations().is_empty());
    }

    #[tokio::test]
    async fn ui_contribution_fills_the_nav_slot() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-inbox-ui-{}-{n}",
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

        let mut module = KnowledgeInboxModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");

        let mut ledger = UiSlotRegistry::new();
        module.register_ui(&mut ledger);
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1, "the Inbox primary-nav page");
        assert_eq!(plan.nav[0].module_id, "intelligence.knowledge_inbox");
        assert_eq!(plan.nav[0].title, "Inbox");
        assert!(plan.nav[0].widget.is_some(), "live widget factory");

        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn inbox_store_roundtrip_resolves_and_filters() {
        // The full store flow the view drives: seed → load → resolve →
        // dismiss → re-filter.
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-inbox-store-{}-{n}",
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

        insert_item(
            &host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("decision", "ship the ledger-sync v2.4", Some("U01ALEX01")),
            1, 1,
        )
        .expect("insert decision");
        insert_item(
            &host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("action_item", "publish the runbook", Some("U03DEVON3")),
            1, 1,
        )
        .expect("insert action item");
        insert_item(
            &host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
            &item("risk", "WAL decoder regression", None),
            1, 1,
        )
        .expect("insert risk");

        // Default inbox: all three open items, newest first.
        let rows = crate::features::intelligence::shared::knowledge_store::load_inbox_items(
            &host, "T08ACME99", &["open"], &[],
        )
        .expect("load");
        assert_eq!(rows.len(), 3);
        let cards = build_cards(&rows, "U01ALEX01", &InboxFilter::default());
        assert_eq!(cards.len(), 3);
        assert_eq!(kind_counts(&rows)[0], ("decision", 1));

        // Assigned to me: only the decision.
        let mut filter = InboxFilter::default();
        filter.assigned_to_me = true;
        let cards = build_cards(&rows, "U01ALEX01", &filter);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].row.kind, "decision");

        // Resolve + dismiss leave one open item (the load orders newest
        // id first: rows[0] = risk, rows[1] = action_item, rows[2] =
        // decision).
        set_item_status(&host, rows[0].id, STATUS_RESOLVED).expect("resolve");
        set_item_status(&host, rows[1].id, STATUS_DISMISSED).expect("dismiss");
        let rows = crate::features::intelligence::shared::knowledge_store::load_inbox_items(
            &host, "T08ACME99", &["open"], &[],
        )
        .expect("load");
        assert_eq!(rows.len(), 1, "resolved + dismissed leave the default view");
        assert_eq!(rows[0].kind, "decision");

        // Include-completed shows all three again with their statuses.
        let rows = crate::features::intelligence::shared::knowledge_store::load_inbox_items(
            &host, "T08ACME99", &["open", STATUS_RESOLVED, STATUS_DISMISSED], &[],
        )
        .expect("load");
        assert_eq!(rows.len(), 3);

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn init_before_registration_stays_bookkeeping_only() {
        let module = KnowledgeInboxModule::new();
        let mut ledger = UiSlotRegistry::new();
        module.register_ui(&mut ledger);
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1);
        assert!(plan.nav[0].widget.is_none(), "no factory without state");
    }
}
