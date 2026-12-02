//! `settings` — the settings hub feature manager (tasks.json `P1-04`).
//!
//! Coordinates the four fallback preferences-tab subfeatures
//! (`settings.ai_server`, `settings.slack_sync`, `settings.intelligence`,
//! `settings.storage_privacy`), each registering an `AdwPreferencesPage`
//! into the shell's `preferences.page` slot (PSD 4.3) through
//! [`crate::features::settings::shared::fallback_tab_contribution`].
//!
//! The manager itself owns no UI: it hosts the `settings.tab:*` capability
//! namespace and traverses its children generically via [`ManagerCore`], so
//! removing any subfeature folder (PSD 7 removal matrix) compiles cleanly.
//! Children are never referenced by concrete type here — only through their
//! runtime manifests.

use tracing::info;

use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};

/// The settings hub manager (PSD 4.1 `FeatureManager`).
pub struct SettingsManager {
    children: ManagerCore,
}

impl SettingsManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
        }
    }

    /// Child manifests currently advertising a fallback preferences tab
    /// (`settings.tab:<name>` capability tokens).
    pub fn fallback_tab_ids(&self) -> Vec<&'static str> {
        self.children
            .children()
            .iter()
            .filter(|child| {
                child
                    .manifest()
                    .provides
                    .iter()
                    .any(|cap| cap.starts_with("settings.tab:"))
            })
            .map(|child| child.manifest().id)
            .collect()
    }
}

impl Default for SettingsManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for SettingsManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SETTINGS
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(
            module = self.manifest().id,
            fallback_tabs = self.fallback_tab_ids().len(),
            "settings hub initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(
            module = self.manifest().id,
            tabs = ?self.fallback_tab_ids(),
            "settings hub started"
        );
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "settings hub stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "settings hub toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for SettingsManager {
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
    use crate::core::application::gui_shell::ShellPlan;
    use crate::core::application::ui_slots::UiSlotRegistry;
    use crate::core::application::ApplicationManager;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-settings-test-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn fresh_manager_has_no_children_or_tabs() {
        let manager = SettingsManager::new();
        assert!(manager.fallback_tab_ids().is_empty());
        assert!(manager.children().is_empty());
        assert_eq!(manager.manifest().id, "settings");
        assert_eq!(
            manager.manifest().entry_struct,
            "SettingsManager",
            "generated MANIFEST_SETTINGS must mirror feature.toml"
        );
    }

    #[test]
    fn generated_tree_wires_settings_with_active_tab_children() {
        let registry = crate::build_module_tree();
        let modules = registry.walk();

        assert!(
            modules.iter().any(|m| m.manifest().id == "settings"),
            "the generated registry must contain the settings hub"
        );

        let settings = modules
            .iter()
            .find(|m| m.manifest().id == "settings")
            .and_then(|m| m.as_manager_ref())
            .expect("settings must be a FeatureManager");
        let ids: Vec<&str> = settings
            .children()
            .iter()
            .map(|child| child.manifest().id)
            .collect();
        assert_eq!(
            ids,
            vec![
                "settings.intelligence",
            ],
            "codegen attaches build-enabled children in topological/ID order; \
             settings.ai_server (P1-05), settings.slack_sync (P2-07) and \
             settings.storage_privacy (P6-01 → workspace_ux.privacy_ops) are \
             dormant — their tabs are owned by llm_providers / collection / \
             workspace_ux"
        );
        assert!(
            !modules.iter().any(|m| m.manifest().id == "settings.ai_server"),
            "the retired placeholder must not be part of the compiled tree"
        );
    }

    #[tokio::test]
    async fn collect_ui_slots_exposes_the_remaining_fallback_preference_tabs() {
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

        let ledger: UiSlotRegistry = registry.collect_ui_slots(&ctx).await;
        let plan = ShellPlan::build(&ledger);

        let titles: Vec<&str> = plan
            .preference_pages
            .iter()
            .map(|page| page.title.as_str())
            .collect();
        assert_eq!(
            titles,
            vec!["Slack Sync", "AI Server", "Intelligence", "Storage & Privacy"],
            "the full tree still shows four tabs; Tab 1 is owned by \
             llm_providers (P2-07) and Tab 4 by workspace_ux.privacy_ops \
             (P6-01) instead of the retired placeholders"
        );
        assert_eq!(
            plan.preference_pages[0].module_id, "collection",
            "Tab 2 owner is collection (PSD 4.3/6.1, P2-07)"
        );
        assert_eq!(
            plan.preference_pages[1].module_id, "llm_providers",
            "Tab 1 owner is the llm_providers hub (PSD 4.3/6.3)"
        );
        // The hub contributes no nav pages, drawers or onboarding of its
        // OWN — the single nav page is the Search view and the single
        // drawer page is the Thread Inspector (P3-04, search.search_
        // explorer). The one status pill belongs to
        // collection.realtime_sync (PSD 4.3 gives the live Sync pill to
        // that subfeature, not to settings).
        assert_eq!(plan.nav.len(), 4, "Search + Ask + Inbox + Timelines pages");
        let nav_ids: Vec<&str> = plan.nav.iter().map(|page| page.module_id).collect();
        assert!(
            nav_ids.contains(&"search.search_explorer"),
            "the Search page (P3-04)"
        );
        assert!(nav_ids.contains(&"qa.ask_view"), "the Ask page (P4-03)");
        assert_eq!(plan.status_pills.len(), 1);
        assert_eq!(plan.status_pills[0].module_id, "collection.realtime_sync");
        assert_eq!(plan.drawer.len(), 1);
        assert_eq!(plan.drawer[0].module_id, "search.search_explorer");
        assert!(plan.onboarding.is_none());

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
