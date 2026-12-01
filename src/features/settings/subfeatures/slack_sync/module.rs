//! `settings.slack_sync` — fallback Slack Sync preferences tab (tasks.json
//! `P1-04`).
//!
//! Contributes the "Slack Sync" tab to the shell's `preferences.page` slot
//! (PSD 4.3) until `collection` — the Tab 2 owner per PSD 4.3 — lands; that
//! task retires this subfeature by flipping `lifecycle.build_enabled` in its
//! `feature.toml`.

use crate::core::application::ui_slots::UiSlotRegistry;
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::settings::shared::{fallback_tab_contribution, TabDescriptor};

/// Static descriptor for this fallback tab.
pub static TAB: TabDescriptor = TabDescriptor {
    title: "Slack Sync",
    pending_rows: &[
        (
            "Workspace connection",
            "CDP auth bootstrap, historical backfill and the real-time WebSocket \
             status arrive with the collection feature (P2-02+).",
        ),
        (
            "Re-authentication & sync pacing",
            "Sign In / Re-Authenticate actions and the power-aware backoff \
             controls arrive with the collection feature (P2-04+).",
        ),
    ],
};

/// Fallback tab module providing the `settings.tab:slack_sync` capability.
pub struct SlackSyncTabModule;

impl SlackSyncTabModule {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SlackSyncTabModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for SlackSyncTabModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SETTINGS_SLACK_SYNC
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        slots.register(fallback_tab_contribution(self.manifest().id, &TAB));
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        tracing::info!(module = self.manifest().id, "fallback Slack Sync tab registered");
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
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        tracing::info!(module = self.manifest().id, %enabled, "Slack Sync tab toggled");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::UiSlot;

    #[test]
    fn registers_preferences_page_slot() {
        let module = SlackSyncTabModule::new();
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        let pages = slots.contributions_for(UiSlot::PreferencesPage);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].title, "Slack Sync");
        assert_eq!(pages[0].module_id, "settings.slack_sync");
        assert!(pages[0].widget.is_some());
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = SlackSyncTabModule::new();
        assert_eq!(module.manifest().id, "settings.slack_sync");
        assert_eq!(module.manifest().parent, Some("settings"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"settings.tab:slack_sync"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.manifest().entry_struct, "SlackSyncTabModule");
    }
}
