//! The runtime module registry (PSD 4.1/4.2).
//!
//! Roots are attached by the generated registry (`build.rs` codegen) in
//! topological order. The registry drives the shared lifecycle, runtime
//! enable/disable transitions and subtree queries.

use tracing::{info, warn};

use super::error::ModuleError;
use super::{FeatureModule, ModuleContext, walk_tree};

/// Mutable depth-first search for a module by ID.
fn find_in<'a>(
    modules: &'a mut [Box<dyn FeatureModule>],
    id: &str,
) -> Option<&'a mut Box<dyn FeatureModule>> {
    for module in modules.iter_mut() {
        if module.manifest().id == id {
            return Some(module);
        }
        if let Some(manager) = module.as_manager()
            && let Some(found) = find_in(manager.children_mut(), id)
        {
            return Some(found);
        }
    }
    None
}

/// Owner of the discovered, attached module tree.
#[derive(Default)]
pub struct ModuleRegistry {
    roots: Vec<Box<dyn FeatureModule>>,
}

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach a top-level module (generated code calls this per root).
    pub fn attach_root(&mut self, module: Box<dyn FeatureModule>) {
        self.roots.push(module);
    }

    /// Total number of modules in the tree (roots + all descendants).
    pub fn len(&self) -> usize {
        self.walk().len()
    }

    /// `true` when no module was discovered (pre-feature bootstrap).
    pub fn is_empty(&self) -> bool {
        self.walk().is_empty()
    }

    /// Depth-first snapshot of every module in the tree.
    pub fn walk(&self) -> Vec<&dyn FeatureModule> {
        let mut modules = Vec::new();
        for root in &self.roots {
            walk_tree(root.as_ref(), &mut modules);
        }
        modules
    }

    /// Collect every runtime-enabled module's UI contributions into the
    /// shell slot ledger (PSD 4.3, `P1-03`).
    ///
    /// Called once after `init_all`/`start_all` on the GTK main thread. The
    /// walk order is topological, so parent features contribute before their
    /// subfeatures and the resulting slot order is stable. Runtime-disabled
    /// modules are skipped, matching the `init`/`start` filter exactly.
    pub async fn collect_ui_slots(
        &self,
        ctx: &ModuleContext,
    ) -> crate::core::application::ui_slots::UiSlotRegistry {
        let mut slots = crate::core::application::ui_slots::UiSlotRegistry::new();
        for module in self.walk() {
            let manifest = module.manifest();
            let enabled = ctx
                .config
                .read()
                .await
                .is_enabled(manifest.id, manifest.runtime_enabled_by_default);
            if !enabled {
                tracing::debug!(module = manifest.id, "runtime-disabled: skipping UI slots");
                continue;
            }
            module.register_ui(&mut slots);
        }
        slots
    }

    /// Run `init` on every runtime-enabled module in topological order.
    pub async fn init_all(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        let meta: Vec<(&'static str, bool)> = self
            .walk()
            .iter()
            .map(|m| (m.manifest().id, m.manifest().runtime_enabled_by_default))
            .collect();
        for (id, default_on) in meta {
            if !ctx.config.read().await.is_enabled(id, default_on) {
                info!(module = id, "runtime-disabled: skipping init");
                continue;
            }
            if let Some(target) = find_in(&mut self.roots, id) {
                target.init(ctx).await.map_err(|err| {
                    warn!(module = id, %err, "module init failed");
                    err
                })?;
            }
        }
        info!(modules = self.len(), "module registry initialized");
        Ok(())
    }

    /// Run `start` on every runtime-enabled module in topological order.
    pub async fn start_all(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        let meta: Vec<(&'static str, bool)> = self
            .walk()
            .iter()
            .map(|m| (m.manifest().id, m.manifest().runtime_enabled_by_default))
            .collect();
        for (id, default_on) in meta {
            if !ctx.config.read().await.is_enabled(id, default_on) {
                info!(module = id, "runtime-disabled: skipping start");
                continue;
            }
            if let Some(target) = find_in(&mut self.roots, id) {
                target.start(ctx).await.map_err(|err| {
                    warn!(module = id, %err, "module start failed");
                    err
                })?;
            }
        }
        info!(modules = self.len(), "module registry started");
        Ok(())
    }

    /// Run `stop` on every module in reverse topological order (children
    /// first), tolerating failures so shutdown always completes.
    pub async fn stop_all(&mut self) {
        let mut ids: Vec<&'static str> = self.walk().iter().map(|m| m.manifest().id).collect();
        ids.reverse();
        for id in ids {
            if let Some(target) = find_in(&mut self.roots, id)
                && let Err(err) = target.stop().await
            {
                warn!(module = id, %err, "module stop failed during shutdown");
            }
        }
    }

    /// Runtime enable/disable transition for one module (PSD 4.1): notifies
    /// the module, records the toggle in its `[modules."<id>"]` config table
    /// and persists `config.toml` when a config path is set.
    pub async fn set_runtime_enabled(
        &mut self,
        ctx: &ModuleContext,
        id: &str,
        enabled: bool,
    ) -> Result<(), ModuleError> {
        {
            let mut config = ctx.config.write().await;
            let known_in_tree = self.walk().iter().any(|m| m.manifest().id == id);
            if config.module(id).is_none() && !known_in_tree {
                return Err(ModuleError::NotFound {
                    module: id.to_string(),
                });
            }
            config.set_enabled(id, enabled);
            if let Some(path) = &ctx.config_path {
                config.save(path)?;
            }
        }
        if let Some(target) = find_in(&mut self.roots, id) {
            target.set_enabled(enabled, ctx).await?;
        }
        info!(module = id, %enabled, "runtime toggle applied");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_registry_has_no_modules() {
        let registry = ModuleRegistry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
        assert!(registry.walk().is_empty());
    }

    #[test]
    fn walk_snapshot_contains_all_manifests() {
        let mut registry = ModuleRegistry::new();
        registry.attach_root(Box::new(
            crate::core::module_registry::mock::MockModule::with_manifest(
                "snap.a",
                crate::core::module_registry::mock::test_manifest("snap.a"),
            ),
        ));
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.walk()[0].manifest().id, "snap.a");
    }
}
