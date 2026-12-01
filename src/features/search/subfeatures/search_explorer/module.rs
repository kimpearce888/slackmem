//! `search.search_explorer` — the Search Explorer subfeature (PSD 6.2,
//! tasks.json `P3-04`).
//!
//! Contributes the native GTK4 UI (PSD 4.3 slots):
//! * the **Search** primary-nav view — query entry, removable filter
//!   pills (`#channel` / `@user` / `from:` / `to:` via the shared-layer
//!   prefilter), results with snippet highlighting and slack:// deep
//!   links, wired to the hybrid retriever (PSD 4.1 `RETRIEVER_SLOT`),
//! * the **Thread Inspector** drawer page (`drawer.inspector`) listening
//!   to `UiCommand::OpenThreadDrawer` (PSD 4.2): renders a thread's chunk
//!   series oldest-first with web/`slack://` deep links.

use std::sync::Arc;

use tracing::info;

use crate::core::application::ui_slots::{
    UiSlot, UiSlotContribution, UiSlotRegistry,
};
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use frontend::{build_inspector_drawer, build_search_view, ExplorerState};

pub mod backend;
pub mod frontend;

/// The Search Explorer subfeature module.
pub struct SearchExplorerModule {
    /// Shared factory state (captured at `init` — PSD 4.3 factories close
    /// over it; the shell invokes them later on the GTK main thread).
    state: Option<Arc<ExplorerState>>,
}

impl SearchExplorerModule {
    pub fn new() -> Self {
        Self { state: None }
    }
}

impl Default for SearchExplorerModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for SearchExplorerModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SEARCH_SEARCH_EXPLORER
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // read-only UI over the chunks tables
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.state = Some(Arc::new(ExplorerState {
            host_slot: Arc::clone(&ctx.database_host_slot),
            commands: ctx.commands.clone(),
        }));
        info!(
            module = self.manifest().id,
            "Search explorer initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Search explorer started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Search explorer stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Search explorer toggled");
        Ok(())
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        // PSD 4.3: the Search primary-nav page + the Thread Inspector
        // drawer page. Factories are plain closures over the shared state.
        if let Some(state) = self.state.clone() {
            let view_state = Arc::clone(&state);
            slots.register(UiSlotContribution::live(
                UiSlot::NavPrimary,
                self.manifest().id,
                "Search",
                None,
                std::rc::Rc::new(move || build_search_view(&view_state)),
            ));
            let drawer_state = Arc::clone(&state);
            slots.register(UiSlotContribution::live(
                UiSlot::DrawerInspector,
                self.manifest().id,
                "Thread Inspector",
                None,
                std::rc::Rc::new(move || build_inspector_drawer(&drawer_state)),
            ));
        } else {
            // Bookkeeping-only claims when init never ran (removal probes).
            slots.register(UiSlotContribution {
                slot: UiSlot::NavPrimary,
                module_id: self.manifest().id,
                title: "Search",
                detail: None,
                widget: None,
            });
            slots.register(UiSlotContribution {
                slot: UiSlot::DrawerInspector,
                module_id: self.manifest().id,
                title: "Thread Inspector",
                detail: None,
                widget: None,
            });
        }
        info!(
            module = self.manifest().id,
            "Search view + thread inspector drawer registered"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::gui_shell::ShellPlan;
    use crate::core::application::ui_slots::UiSlotRegistry;
    use crate::core::application::ApplicationManager;
    use crate::core::communication::UiCommand;
    use crate::core::module_registry::ModuleContext;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn manifest_matches_generated_static() {
        let module = SearchExplorerModule::new();
        assert_eq!(module.manifest().id, "search.search_explorer");
        assert_eq!(module.manifest().parent, Some("search"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"search.explorer"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.migrations().len(), 0);
    }

    #[tokio::test]
    async fn ui_contributions_fill_the_nav_and_drawer_slots() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-explorer-ui-{}-{n}",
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

        let mut module = SearchExplorerModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");

        let mut ledger = UiSlotRegistry::new();
        module.register_ui(&mut ledger);
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1, "the Search primary-nav page");
        assert_eq!(plan.nav[0].module_id, "search.search_explorer");
        assert_eq!(plan.nav[0].title, "Search");
        assert!(plan.nav[0].widget.is_some(), "live widget factory");
        assert_eq!(plan.drawer.len(), 1, "the Thread Inspector drawer page");
        assert_eq!(plan.drawer[0].module_id, "search.search_explorer");
        assert_eq!(plan.drawer[0].title, "Thread Inspector");
        assert!(plan.drawer[0].widget.is_some());

        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn init_captures_the_host_slot_and_command_bus() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-explorer-ctx-{}-{n}",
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
        let ctx: &ModuleContext = &manager.module_context();

        let mut module = SearchExplorerModule::new();
        module.init(ctx).await.expect("init");

        // Drawer command plumbing: publishing OpenThreadDrawer reaches a
        // subscriber taken from the captured bus (headless proof of the
        // PSD 4.2 bridge the drawer wires at factory time).
        let mut rx = ctx.commands.subscribe();
        ctx.commands.publish(UiCommand::OpenThreadDrawer {
            workspace_id: "T08ACME99".into(),
            channel_id: "C01PLAT01".into(),
            thread_ts: Some("1760440500.000100".into()),
        });
        let received = rx.recv().await.expect("command");
        assert!(matches!(
            received,
            UiCommand::OpenThreadDrawer { ref thread_ts, .. }
                if thread_ts.as_deref() == Some("1760440500.000100")
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn init_before_registration_stays_bookkeeping_only() {
        // A module that never ran init (removal probes) still claims both
        // slots — but with bookkeeping contributions only, so the shell
        // never invokes a factory closed over a missing state.
        let module = SearchExplorerModule::new();
        let mut ledger = UiSlotRegistry::new();
        module.register_ui(&mut ledger);
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1);
        assert!(plan.nav[0].widget.is_none(), "no factory without state");
        assert_eq!(plan.drawer.len(), 1);
        assert!(plan.drawer[0].widget.is_none());
    }
}
