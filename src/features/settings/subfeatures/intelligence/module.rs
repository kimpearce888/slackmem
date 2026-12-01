//! `settings.intelligence` — fallback Intelligence preferences tab
//! (tasks.json `P1-04`).
//!
//! Contributes the "Intelligence" tab to the shell's `preferences.page`
//! slot (PSD 4.3) until the `intelligence` feature — the Tab 3 owner per
//! PSD 4.3 — lands; that task retires this subfeature by flipping
//! `lifecycle.build_enabled` in its `feature.toml`.

use crate::core::application::ui_slots::UiSlotRegistry;
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::settings::shared::{fallback_tab_contribution, TabDescriptor};

/// Static descriptor for this fallback tab.
pub static TAB: TabDescriptor = TabDescriptor {
    title: "Intelligence",
    pending_rows: &[
        (
            "Extraction cadence & power gates",
            "Decision/action-item/risk/question extraction pacing, idle and \
             battery gating arrive with the intelligence feature (P5-01+).",
        ),
        (
            "Model selection",
            "Embedding and reranker model configuration arrives with the \
             intelligence feature (P5-02+).",
        ),
    ],
};

/// Fallback tab module providing the `settings.tab:intelligence` capability.
pub struct IntelligenceTabModule;

impl IntelligenceTabModule {
    pub fn new() -> Self {
        Self
    }
}

impl Default for IntelligenceTabModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for IntelligenceTabModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SETTINGS_INTELLIGENCE
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        slots.register(fallback_tab_contribution(self.manifest().id, &TAB));
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        tracing::info!(module = self.manifest().id, "fallback Intelligence tab registered");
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
        tracing::info!(module = self.manifest().id, %enabled, "Intelligence tab toggled");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::UiSlot;

    #[test]
    fn registers_preferences_page_slot() {
        let module = IntelligenceTabModule::new();
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        let pages = slots.contributions_for(UiSlot::PreferencesPage);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].title, "Intelligence");
        assert_eq!(pages[0].module_id, "settings.intelligence");
        assert!(pages[0].widget.is_some());
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = IntelligenceTabModule::new();
        assert_eq!(module.manifest().id, "settings.intelligence");
        assert_eq!(module.manifest().parent, Some("settings"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"settings.tab:intelligence"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.manifest().entry_struct, "IntelligenceTabModule");
    }
}
