//! `intelligence.power_idle_gate` — power/idle gate subfeature (PSD 7,
//! tasks.json `P5-01`).
//!
//! Owns the three scheduling primitives the background intelligence
//! workers use:
//! * the **power gate** — zbus `org.freedesktop.UPower` battery reads;
//!   scans pause while discharging (degrades safely without UPower),
//! * the **idle gate** — D-Bus screensaver idle detection; scans wait
//!   for ≥15 minutes of user inactivity (unknown blocks, conservative),
//! * the **concurrency gate** — exactly ONE background job at a time
//!   with IMMEDIATE interactive Q&A preemption ([`shared::GateLock`]).
//! Plus the zero-LLM settled-thread filter ([`services::settled`]).

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::intelligence::shared::IntelligenceGateHandle;

pub mod services;

/// The power/idle gate subfeature module.
pub struct PowerIdleGateModule {
    /// The shared gate (concurrency-1 + preemption).
    gate: Arc<crate::features::intelligence::shared::GateLock>,
}

impl PowerIdleGateModule {
    pub fn new() -> Self {
        Self {
            gate: Arc::new(crate::features::intelligence::shared::GateLock::new()),
        }
    }
}

impl Default for PowerIdleGateModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for PowerIdleGateModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_INTELLIGENCE_POWER_IDLE_GATE
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // scheduling primitives only; aggregates read chunks
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(
            module = self.manifest().id,
            "power/idle gate initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "power/idle gate started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "power/idle gate stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "power/idle gate toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        Some(Arc::new(IntelligenceGateHandle {
            gate: Arc::clone(&self.gate),
        }) as Arc<dyn DomainCapability>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ApplicationManager;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn manifest_matches_generated_static() {
        let module = PowerIdleGateModule::new();
        assert_eq!(module.manifest().id, "intelligence.power_idle_gate");
        assert_eq!(module.manifest().parent, Some("intelligence"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"intelligence.power_idle_gate"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(module.migrations().is_empty());
    }

    #[tokio::test]
    async fn capability_downcasts_to_the_shared_gate_handle() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-gate-cap-{}-{n}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();

        let mut module = PowerIdleGateModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");

        let capability = module.domain_capability().expect("handle present");
        let any: Arc<dyn std::any::Any + Send + Sync> = capability;
        let handle = any
            .downcast::<IntelligenceGateHandle>()
            .expect("downcast must recover the shared IntelligenceGateHandle");

        // The gate flows through the shared handle: one background job,
        // interactive preemption, release.
        let background = handle.gate.try_background().expect("background");
        assert!(handle.gate.try_background().is_none());
        let generation = background.generation();
        let interactive = handle.gate.interactive_acquire();
        assert!(handle.gate.background_preempted(generation));
        drop(interactive);
        drop(background);
        assert!(handle.gate.is_idle());

        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }
}
