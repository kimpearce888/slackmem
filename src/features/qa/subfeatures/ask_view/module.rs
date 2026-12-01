//! `qa.ask_view` — the GTK Ask View subfeature (PSD 6.2, tasks.json
//! `P4-03`).
//!
//! Contributes the **Ask** primary-nav page: scope filter chips, a mode
//! selector (Ask/Decisions/Timeline/Summary), streaming Markdown answer
//! rendering over the core LLM bridge, clickable `[Mx]` citation pills
//! that publish `UiCommand::OpenThreadDrawer` (exact-message jump into
//! the Thread Inspector Drawer), and a graceful offline-LLM banner.
//! Bridges are taken at USE time (`take_prepare_prompt` /
//! `take_stream_answer` / `take_finalize_answer`) — they only exist
//! after the qa and llm_providers managers start.

use std::sync::Arc;

use tracing::info;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use frontend::{build_ask_view, AskState};

pub mod backend;
pub mod frontend;

/// The Ask View subfeature module.
pub struct AskViewModule {
    /// Shared factory state (captured at `init` — the shell invokes the
    /// factories later on the GTK main thread).
    state: Option<Arc<AskState>>,
}

impl AskViewModule {
    pub fn new() -> Self {
        Self { state: None }
    }
}

impl Default for AskViewModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for AskViewModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_QA_ASK_VIEW
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // read-only view over the existing pipeline
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.state = Some(Arc::new(AskState {
            commands: ctx.commands.clone(),
            host_slot: Arc::clone(&ctx.database_host_slot),
        }));
        info!(module = self.manifest().id, "Ask view initialized");
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Ask view started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Ask view stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Ask view toggled");
        Ok(())
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        if let Some(state) = self.state.clone() {
            let view_state = Arc::clone(&state);
            slots.register(UiSlotContribution::live(
                UiSlot::NavPrimary,
                self.manifest().id,
                "Ask",
                None,
                std::rc::Rc::new(move || build_ask_view(&view_state)),
            ));
        } else {
            // Bookkeeping-only claim when init never ran (removal probes).
            slots.register(UiSlotContribution {
                slot: UiSlot::NavPrimary,
                module_id: self.manifest().id,
                title: "Ask",
                detail: None,
                widget: None,
            });
        }
        info!(
            module = self.manifest().id,
            "Ask view registered in the primary nav"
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
    use backend::view_model;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn manifest_matches_generated_static() {
        let module = AskViewModule::new();
        assert_eq!(module.manifest().id, "qa.ask_view");
        assert_eq!(module.manifest().parent, Some("qa"));
        assert!(
            module.manifest().provides.contains(&"qa.ask_view"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.migrations().len(), 0);
    }

    #[tokio::test]
    async fn ui_contribution_fills_the_nav_slot() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-ask-ui-{}-{n}",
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

        let mut module = AskViewModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");

        let mut ledger = UiSlotRegistry::new();
        module.register_ui(&mut ledger);
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1, "the Ask primary-nav page");
        assert_eq!(plan.nav[0].module_id, "qa.ask_view");
        assert_eq!(plan.nav[0].title, "Ask");
        assert!(plan.nav[0].widget.is_some(), "live widget factory");

        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn init_before_registration_stays_bookkeeping_only() {
        let module = AskViewModule::new();
        let mut ledger = UiSlotRegistry::new();
        module.register_ui(&mut ledger);
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1);
        assert!(plan.nav[0].widget.is_none(), "no factory without state");
    }

    #[test]
    fn backend_view_model_logic_is_exercised() {
        // Scope chips + mode options + citation extraction (the pure
        // backend the view renders from).
        assert_eq!(
            view_model::apply_scope_chip("#eng-platform kubernetes", ""),
            "kubernetes"
        );
        assert_eq!(view_model::mode_options()[1].1, "decisions");
        assert_eq!(
            view_model::extract_citations("per [M1] and [M3]", 3),
            vec!["[M1]".to_string(), "[M3]".to_string()]
        );
    }
}
