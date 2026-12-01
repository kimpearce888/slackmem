//! Test double implementing the full [`FeatureModule`] + [`FeatureManager`]
//! contract. Records lifecycle hook invocations in a process-global log so
//! registry tests can assert exact ordering without downcasting.

use std::sync::{LazyLock, Mutex};

use super::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};

type CallLog = Vec<(&'static str, String)>;

static MOCK_CALLS: LazyLock<Mutex<CallLog>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn record(id: &'static str, action: &str) {
    MOCK_CALLS
        .lock()
        .expect("mock call log mutex")
        .push((id, action.to_string()));
}

/// Return the recorded actions for one module ID (test helper).
pub(crate) fn call_log_for(id: &str) -> Vec<String> {
    MOCK_CALLS
        .lock()
        .expect("mock call log mutex")
        .iter()
        .filter(|(mid, _)| *mid == id)
        .map(|(_, action)| action.clone())
        .collect()
}

/// Canonical test manifest builder (shared by registry and manifest tests).
pub(crate) fn test_manifest(id: &'static str) -> ModuleManifest {
    ModuleManifest {
        id,
        name: id,
        version: "0.0.0",
        kind: super::manifest::ModuleKind::Subfeature,
        parent: None,
        entry_struct: "MockModule",
        build_enabled: true,
        runtime_enabled_by_default: true,
        removable: true,
        mandatory_deps: &[],
        optional_deps: &[],
        provides: &[],
        ui_slots: &[],
    }
}

/// Configurable mock module with an optional embedded manager.
pub(crate) struct MockModule {
    manifest: &'static ModuleManifest,
    pub(crate) manager: Option<ManagerCore>,
}

impl MockModule {
    /// Build from a manifest; the manifest is intentionally leaked so the
    /// module can honor the `&'static` contract (real modules reference
    /// generated `const` statics instead).
    pub(crate) fn with_manifest(_id: &'static str, manifest: ModuleManifest) -> Self {
        Self {
            manifest: Box::leak(Box::new(manifest)),
            manager: None,
        }
    }
}

#[async_trait::async_trait]
impl FeatureModule for MockModule {
    fn manifest(&self) -> &'static ModuleManifest {
        self.manifest
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        record(self.manifest.id, "init");
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        record(self.manifest.id, "start");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        record(self.manifest.id, "stop");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        record(
            self.manifest.id,
            if enabled {
                "set_enabled(true)"
            } else {
                "set_enabled(false)"
            },
        );
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for MockModule {
    fn attach_child(&mut self, child: Box<dyn FeatureModule>) -> Result<(), ModuleError> {
        self.manager
            .get_or_insert_with(ManagerCore::new)
            .attach(child)
    }

    fn children(&self) -> &[Box<dyn FeatureModule>] {
        self.manager
            .as_ref()
            .map(ManagerCore::children)
            .unwrap_or(&[])
    }

    fn children_mut(&mut self) -> &mut [Box<dyn FeatureModule>] {
        self.manager
            .get_or_insert_with(ManagerCore::new)
            .children_mut()
    }

    fn active_children_with_capability(&self, cap: &str) -> Vec<&dyn FeatureModule> {
        self.manager
            .as_ref()
            .map(|core| core.active_children_with_capability(cap))
            .unwrap_or_default()
    }
}
