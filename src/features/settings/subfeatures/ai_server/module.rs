//! `settings.ai_server` — fallback AI Server preferences tab (tasks.json
//! `P1-04`).
//!
//! Contributes the "AI Server" tab to the shell's `preferences.page` slot
//! (PSD 4.3) until `llm_providers` — the Tab 1 owner per PSD 4.3 — lands;
//! that task retires this subfeature by flipping `lifecycle.build_enabled`
//! in its `feature.toml`.

use crate::core::application::ui_slots::UiSlotRegistry;
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::settings::shared::{fallback_tab_contribution, TabDescriptor};

/// Static descriptor for this fallback tab.
pub static TAB: TabDescriptor = TabDescriptor {
    title: "AI Server",
    pending_rows: &[(
        "Local AI server presets",
        "Ollama, LM Studio, Unsloth Studio and custom OpenAI-compatible \
         server rows arrive with the llm_providers feature (P1-05+).",
    )],
};

/// Fallback tab module providing the `settings.tab:ai_server` capability.
pub struct AiServerTabModule;

impl AiServerTabModule {
    pub fn new() -> Self {
        Self
    }
}

impl Default for AiServerTabModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for AiServerTabModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SETTINGS_AI_SERVER
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        slots.register(fallback_tab_contribution(self.manifest().id, &TAB));
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        tracing::info!(module = self.manifest().id, "fallback AI Server tab registered");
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
        tracing::info!(module = self.manifest().id, %enabled, "AI Server tab toggled");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::UiSlot;

    #[test]
    fn registers_preferences_page_slot() {
        let module = AiServerTabModule::new();
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        let pages = slots.contributions_for(UiSlot::PreferencesPage);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].title, "AI Server");
        assert_eq!(pages[0].module_id, "settings.ai_server");
        assert!(pages[0].widget.is_some());
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = AiServerTabModule::new();
        assert_eq!(module.manifest().id, "settings.ai_server");
        assert_eq!(module.manifest().parent, Some("settings"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"settings.tab:ai_server"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.manifest().entry_struct, "AiServerTabModule");
    }
}
