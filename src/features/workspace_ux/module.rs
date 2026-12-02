//! `workspace_ux` — workspace UX feature manager (PSD 4.3, tasks.json
//! `P6-01`).
//!
//! The workspace_ux feature owns the user-facing workspace shell
//! polish: its `privacy_ops` subfeature is the live "Storage & Privacy"
//! preferences tab owner (PSD 4.3 Tab 4) — disk usage breakdown, the
//! XDG Background portal autostart toggle, the atomic encrypted
//! backup/export, the search index rebuild and the double-confirmed
//! full data wipe + keyring purge. It retires the P1-04 fallback
//! `settings.storage_privacy` tab by taking over the
//! `settings.tab:storage_privacy` capability.

use tracing::info;

use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};

/// The workspace_ux feature manager.
pub struct WorkspaceUxManager {
    children: ManagerCore,
}

impl WorkspaceUxManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
        }
    }
}

impl Default for WorkspaceUxManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for WorkspaceUxManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_WORKSPACE_UX
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(
            module = self.manifest().id,
            children = self.children().len(),
            "workspace_ux manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "workspace_ux manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "workspace_ux manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "workspace_ux toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for WorkspaceUxManager {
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

    #[test]
    fn manifest_matches_generated_static() {
        let manager = WorkspaceUxManager::new();
        assert_eq!(manager.manifest().id, "workspace_ux");
        assert_eq!(manager.manifest().entry_struct, "WorkspaceUxManager");
        assert!(manager.manifest().provides.contains(&"workspace_ux.shell"));
    }
}
