//! Recursive module & manager contract (PSD 4.1, tasks.json `P1-02`).
//!
//! Every feature and subfeature is a [`FeatureModule`] whose static metadata
//! comes from its `feature.toml` manifest. Parents act strictly as managers
//! and integration points via [`FeatureManager`]; the generated registry
//! (`build.rs` codegen) attaches children in topological order — no parent
//! file ever hardcodes `mod child;`.

pub mod context;
pub mod error;
pub mod manifest;
pub mod registry;

pub use context::ModuleContext;
pub use error::ModuleError;
// Re-exported API surface consumed by the generated registry statics and by
// feature managers; unused in the bare P1-02 binary.
#[allow(unused_imports)]
pub use manifest::{ModuleKind, ModuleManifest, ModuleMigration};
pub use registry::ModuleRegistry;

use crate::core::application::ui_slots::UiSlotRegistry;

/// Erased payload handed from a subfeature to its parent manager through the
/// parent's `shared/` domain traits (PSD 4.1 "Parent-Child Capability
/// Interfaces").
///
/// Rust cannot downcast `dyn Any` to another trait object, so the subfeature
/// wraps its typed handle (e.g. `features::llm_providers::shared::
/// LlmProviderHandle(Arc<dyn LlmProvider>)`) in this blanket-erased carrier
/// and the parent downcasts to the CONCRETE wrapper defined in its own
/// `shared/` layer. Core never inspects the payload.
pub trait DomainCapability: std::any::Any + Send + Sync + 'static {}

impl<T: std::any::Any + Send + Sync + 'static> DomainCapability for T {}

/// The recursive vertical-slice contract every SlackMem module implements.
#[async_trait::async_trait]
pub trait FeatureModule: Send + Sync {
    /// Static metadata loaded from `feature.toml` (generated const static).
    fn manifest(&self) -> &'static ModuleManifest;

    /// Optional SQLite schema migrations owned exclusively by this module
    /// (executed by the storage feature's `DatabaseHost` from P2-01).
    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    /// Lifecycle hooks called by the parent manager / generated registry.
    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError>;
    async fn start(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError>;
    async fn stop(&mut self) -> Result<(), ModuleError>;

    /// Runtime enable/disable transition without restarting the app
    /// (persisted by the registry into `config.toml`, PSD 5.2).
    async fn set_enabled(&mut self, enabled: bool, ctx: &ModuleContext) -> Result<(), ModuleError>;

    /// Optional UI contributions (Nav tabs, Preferences tabs/rows, Status
    /// pills, Drawers). The shell resolves these at P1-03.
    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        let _ = slots;
    }

    /// Mutable manager view for the generated registry's `attach_child`
    /// wiring (PSD 4.1 signature).
    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        None
    }

    /// Shared (read-only) manager view so the registry can walk or query a
    /// subtree without owning the module mutably.
    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        None
    }

    /// Domain capability exposure point (PSD 4.1): a subfeature hands its
    /// parent a typed handle from the PARENT's `shared/` layer, erased as
    /// [`DomainCapability`]. The parent downcasts to the concrete wrapper
    /// type defined in its own `shared/` folder. Default: no capability.
    fn domain_capability(&self) -> Option<std::sync::Arc<dyn DomainCapability>> {
        None
    }
}

/// Manager-side contract for parent modules (PSD 4.1).
pub trait FeatureManager: FeatureModule {
    /// Called by the generated registry during bootstrap to attach
    /// discovered children in topological order.
    fn attach_child(&mut self, child: Box<dyn FeatureModule>) -> Result<(), ModuleError>;

    /// Attached child modules (PSD: parent-as-manager only — children keep
    /// their own internals).
    fn children(&self) -> &[Box<dyn FeatureModule>];

    /// Mutable children view used by the registry's lifecycle/toggle lookups.
    fn children_mut(&mut self) -> &mut [Box<dyn FeatureModule>];

    /// Attached children exposing the given capability token.
    fn active_children_with_capability(&self, cap: &str) -> Vec<&dyn FeatureModule>;
}

/// Reusable plumbing for [`FeatureManager`] implementations. Concrete feature
/// managers own one of these and delegate the trait methods to it, so the
/// parent-as-manager law needs no boilerplate per feature. Constructed by
/// feature managers from P1-04 onward; exercised by unit tests at P1-02.
#[allow(dead_code)]
#[derive(Default)]
pub struct ManagerCore {
    children: Vec<Box<dyn FeatureModule>>,
}

// Manager plumbing consumed by concrete feature managers from P1-04 onward;
// exercised by unit tests at P1-02.
#[allow(dead_code)]
impl ManagerCore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach(&mut self, child: Box<dyn FeatureModule>) -> Result<(), ModuleError> {
        let id = child.manifest().id;
        if self.children.iter().any(|c| c.manifest().id == id) {
            return Err(ModuleError::DuplicateChild { id });
        }
        self.children.push(child);
        Ok(())
    }

    pub fn children(&self) -> &[Box<dyn FeatureModule>] {
        &self.children
    }

    pub fn active_children_with_capability(&self, cap: &str) -> Vec<&dyn FeatureModule> {
        Self::children(self)
            .iter()
            .map(|child| child.as_ref() as &dyn FeatureModule)
            .filter(|child| child.manifest().provides.contains(&cap))
            .collect()
    }

    pub fn children_mut(&mut self) -> &mut [Box<dyn FeatureModule>] {
        &mut self.children
    }
}

/// Depth-first pre-order walk over the subtree rooted at `module`.
pub fn walk_tree<'a>(module: &'a dyn FeatureModule, out: &mut Vec<&'a dyn FeatureModule>) {
    out.push(module);
    if let Some(manager) = module.as_manager_ref() {
        for child in manager.children() {
            walk_tree(child.as_ref(), out);
        }
    }
}

#[cfg(test)]
pub(crate) mod mock;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::UiSlotRegistry;
    use crate::core::communication::EventBus;
    use crate::core::shared_services::config::SlackMemConfig;
    use crate::core::shared_services::paths::{AppPaths, MockEnv};
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::Arc;

    pub(crate) fn test_manifest(id: &'static str) -> ModuleManifest {
        ModuleManifest {
            id,
            name: id,
            version: "0.0.0",
            kind: ModuleKind::Subfeature,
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
    pub(crate) fn test_context() -> Arc<ModuleContext> {
        let env = MockEnv::new(&[("HOME", "/tmp/slackmem-module-registry-test")]);
        let paths = AppPaths::resolve_from(&env).expect("paths");
        Arc::new(ModuleContext {
            paths: Arc::new(paths),
            config: Arc::new(tokio::sync::RwLock::new(SlackMemConfig::default())),
            secrets: Arc::new(InMemorySecretStore::new()),
            events: EventBus::default(),
            commands: crate::core::communication::CommandBus::default(),
            config_path: None,
            database_host_slot: Default::default(),
        })
    }

    #[tokio::test]
    async fn registry_lifecycle_walks_attached_tree_in_order() {
        let mut root = mock::MockModule::with_manifest("app.root", test_manifest("app.root"));
        let leaf = mock::MockModule::with_manifest("app.leaf", test_manifest("app.leaf"));
        root.manager
            .get_or_insert_with(ManagerCore::new)
            .attach(Box::new(leaf))
            .unwrap();

        let mut registry = ModuleRegistry::new();
        registry.attach_root(Box::new(root));
        assert_eq!(registry.len(), 2);

        let ctx = test_context();
        registry.init_all(&ctx).await.unwrap();
        registry.start_all(&ctx).await.unwrap();
        registry.stop_all().await;

        assert_eq!(
            mock::call_log_for("app.root"),
            vec!["init", "start", "stop"],
            "root lifecycle hooks must fire exactly once in order"
        );
        assert_eq!(
            mock::call_log_for("app.leaf"),
            vec!["init", "start", "stop"]
        );
    }

    #[tokio::test]
    async fn set_runtime_enabled_flips_config_and_notifies_module() {
        let module = mock::MockModule::with_manifest("toggle.x", test_manifest("toggle.x"));

        let mut registry = ModuleRegistry::new();
        registry.attach_root(Box::new(module));

        let ctx = test_context();
        registry
            .set_runtime_enabled(&ctx, "toggle.x", false)
            .await
            .unwrap();

        let enabled = ctx.config.read().await.is_enabled("toggle.x", true);
        assert!(!enabled, "config table must record the runtime toggle");

        registry.init_all(&ctx).await.unwrap();
        registry.start_all(&ctx).await.unwrap();
        // A runtime-disabled module must receive set_enabled and skip init/start.
        assert_eq!(
            mock::call_log_for("toggle.x"),
            vec!["set_enabled(false)"],
            "disabled module skips init/start"
        );
    }

    #[tokio::test]
    async fn unknown_module_toggle_is_reported() {
        let mut registry = ModuleRegistry::new();
        let ctx = test_context();
        let err = registry
            .set_runtime_enabled(&ctx, "ghost.module", true)
            .await
            .unwrap_err();
        assert!(matches!(err, ModuleError::NotFound { .. }));
    }

    #[test]
    fn manager_core_rejects_duplicate_children_and_filters_capabilities() {
        let mut core = ManagerCore::new();
        core.attach(Box::new(mock::MockModule::with_manifest(
            "prov.a",
            ModuleManifest {
                provides: &["llm_provider:demo"],
                ..test_manifest("prov.a")
            },
        )))
        .unwrap();
        core.attach(Box::new(mock::MockModule::with_manifest(
            "prov.b",
            test_manifest("prov.b"),
        )))
        .unwrap();
        assert!(
            core.attach(Box::new(mock::MockModule::with_manifest(
                "prov.a",
                test_manifest("prov.a")
            )))
            .is_err()
        );

        let active = core.active_children_with_capability("llm_provider:demo");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].manifest().id, "prov.a");
        assert!(
            core.active_children_with_capability("missing:cap")
                .is_empty()
        );
    }

    #[test]
    fn walk_tree_visits_children_depth_first() {
        let mut root = mock::MockModule::with_manifest("w.root", test_manifest("w.root"));
        let mut mid = mock::MockModule::with_manifest("w.mid", test_manifest("w.mid"));
        mid.manager
            .get_or_insert_with(ManagerCore::new)
            .attach(Box::new(mock::MockModule::with_manifest(
                "w.leaf",
                test_manifest("w.leaf"),
            )))
            .unwrap();
        root.manager
            .get_or_insert_with(ManagerCore::new)
            .attach(Box::new(mid))
            .unwrap();

        let mut out = Vec::new();
        walk_tree(&root, &mut out);
        let ids: Vec<&'static str> = out.iter().map(|m| m.manifest().id).collect();
        assert_eq!(ids, vec!["w.root", "w.mid", "w.leaf"]);
    }

    #[test]
    fn default_register_ui_is_a_noop() {
        let module = mock::MockModule::with_manifest("ui.none", test_manifest("ui.none"));
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        assert!(slots.contributions().is_empty());
    }
}
