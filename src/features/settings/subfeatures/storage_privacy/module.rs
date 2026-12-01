//! `settings.storage_privacy` — fallback Storage & Privacy preferences tab
//! (tasks.json `P1-04`).
//!
//! Contributes the "Storage & Privacy" tab to the shell's
//! `preferences.page` slot (PSD 4.3) until `workspace_ux.storage_privacy` —
//! the Tab 4 owner per PSD 4.3 — lands; that task retires this subfeature
//! by flipping `lifecycle.build_enabled` in its `feature.toml`.

use crate::core::application::ui_slots::UiSlotRegistry;
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::settings::shared::{fallback_tab_contribution, TabDescriptor};

/// Static descriptor for this fallback tab.
pub static TAB: TabDescriptor = TabDescriptor {
    title: "Storage & Privacy",
    pending_rows: &[
        (
            "Local storage overview",
            "Live disk usage bars for `memory.db`, `vectors.usearch` and `models/` \
             arrive with the workspace_ux feature (P5+).",
        ),
        (
            "Background sync & data lifecycle",
            "The XDG background sync portal switch, index rebuild, encrypted \
             backup export and double-confirmed data deletion arrive with \
             workspace_ux.storage_privacy.",
        ),
    ],
};

/// Fallback tab module providing the `settings.tab:storage_privacy` capability.
pub struct StoragePrivacyTabModule;

impl StoragePrivacyTabModule {
    pub fn new() -> Self {
        Self
    }
}

impl Default for StoragePrivacyTabModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for StoragePrivacyTabModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SETTINGS_STORAGE_PRIVACY
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        slots.register(fallback_tab_contribution(self.manifest().id, &TAB));
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        tracing::info!(
            module = self.manifest().id,
            "fallback Storage & Privacy tab registered"
        );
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
        tracing::info!(
            module = self.manifest().id,
            %enabled,
            "Storage & Privacy tab toggled"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::UiSlot;

    #[test]
    fn registers_preferences_page_slot() {
        let module = StoragePrivacyTabModule::new();
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        let pages = slots.contributions_for(UiSlot::PreferencesPage);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].title, "Storage & Privacy");
        assert_eq!(pages[0].module_id, "settings.storage_privacy");
        assert!(pages[0].widget.is_some());
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = StoragePrivacyTabModule::new();
        assert_eq!(module.manifest().id, "settings.storage_privacy");
        assert_eq!(module.manifest().parent, Some("settings"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"settings.tab:storage_privacy"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.manifest().entry_struct, "StoragePrivacyTabModule");
    }
}
