//! `storage` — storage feature manager (PSD 4.4, tasks.json `P2-01`).
//!
//! The storage feature owns the persistence backbone: its `sqlite_store`
//! subfeature exposes the SQLCipher [`DatabaseHost`](features::storage::
//! sqlite_store::services::DatabaseHost) that the composition root drives
//! cross-module migrations through (PSD 4.1 capability hand-off), and
//! future subfeatures (row-level TTL sweeps, retention policies) attach
//! under this manager. It contributes no UI at P2-01 — the Storage &
//! Privacy preferences tab belongs to `workspace_ux.storage_privacy`
//! (PSD 4.3).

use tracing::info;

use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};

/// The storage feature manager.
pub struct StorageManager {
    children: ManagerCore,
}

impl StorageManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
        }
    }
}

impl Default for StorageManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for StorageManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_STORAGE
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(
            module = self.manifest().id,
            children = self.children().len(),
            "Storage manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Storage manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Storage manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Storage manager toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for StorageManager {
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
        let manager = StorageManager::new();
        assert_eq!(manager.manifest().id, "storage");
        assert_eq!(manager.manifest().entry_struct, "StorageManager");
        assert!(
            manager.manifest().provides.contains(&"storage.host"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(manager.children().is_empty(), "children attach via codegen");
    }
}
