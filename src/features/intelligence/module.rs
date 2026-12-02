//! `intelligence` — background intelligence feature manager (PSD 7,
//! tasks.json `P5-01`).
//!
//! Coordinates the background workers (settled-thread scanning, P5-02
//! extraction) through the scheduling primitives of the attached
//! `power_idle_gate` child: the concurrency-1 gate with interactive
//! preemption, the power rule (no scans while discharging), and the
//! idle rule (≥15 min of user inactivity). The manager exposes the
//! combined gate via the PSD 4.1 capability mechanism
//! (`shared::IntelligenceGateHandle`).

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};
use crate::features::intelligence::shared::IntelligenceGateHandle;
use crate::features::intelligence::shared::{battery, idle};

/// The intelligence feature manager.
pub struct IntelligenceManager {
    children: ManagerCore,
}

impl IntelligenceManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
        }
    }

    /// Discover the attached gate child (`intelligence.power_idle_gate`
    /// capability providers, PSD 4.1 downcast).
    fn gate_handle(&self) -> Option<IntelligenceGateHandle> {
        for module in self.children.children() {
            if !module
                .manifest()
                .provides
                .contains(&"intelligence.power_idle_gate")
            {
                continue;
            }
            let Some(capability) = module.domain_capability() else {
                continue;
            };
            let any: Arc<dyn std::any::Any + Send + Sync> = capability;
            if let Ok(handle) = Arc::clone(&any).downcast::<IntelligenceGateHandle>() {
                return Some((*handle).clone());
            }
        }
        None
    }

    /// The combined scheduling decision (PSD 7): background work may
    /// start iff the power rule allows it AND the idle rule allows it
    /// AND the concurrency gate is free. Returns the background guard on
    /// success.
    pub fn try_start_background_scan(
        &self,
    ) -> Result<crate::features::intelligence::shared::BackgroundGuard, BackgroundBlocked> {
        let gate = self.gate_handle().ok_or(BackgroundBlocked::NoGate)?;
        if !battery::should_run_background(battery::upower_battery()) {
            return Err(BackgroundBlocked::OnBattery);
        }
        if !idle::idle_ok_for_scan(idle::dbus_idle_seconds()) {
            return Err(BackgroundBlocked::NotIdle);
        }
        gate.gate
            .try_background()
            .ok_or(BackgroundBlocked::Busy)
    }
}

/// Why a background scan could not start (PSD 7 scheduling rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BackgroundBlocked {
    /// No gate child attached (removal probe).
    #[error("no power/idle gate attached")]
    NoGate,
    /// The machine is running on battery.
    #[error("background work paused: running on battery")]
    OnBattery,
    /// The user is active (idle below threshold or unknown).
    #[error("background work paused: user active")]
    NotIdle,
    /// Another job (background or interactive) holds the gate.
    #[error("background work paused: gate busy (concurrency=1)")]
    Busy,
}

impl Default for IntelligenceManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for IntelligenceManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_INTELLIGENCE
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // the extraction tables land with P5-02
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(
            module = self.manifest().id,
            "Intelligence manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Intelligence manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Intelligence manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Intelligence manager toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for IntelligenceManager {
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
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use crate::core::module_registry::DomainCapability;
    use crate::features::intelligence::shared::{GateLock, IntelligenceGateHandle};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn manifest_matches_generated_static() {
        let manager = IntelligenceManager::new();
        assert_eq!(manager.manifest().id, "intelligence");
        assert_eq!(manager.manifest().entry_struct, "IntelligenceManager");
        assert!(
            manager
                .manifest()
                .provides
                .contains(&"intelligence.gate"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(manager.migrations().is_empty());
    }

    #[tokio::test]
    async fn gate_child_downcasts_and_scheduling_rules_engage() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-intel-{}-{n}",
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
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        registry.start_all(&ctx).await.expect("modules start");
        run_database_migrations(&registry, &ctx).await.expect("migrations");

        // REMOVABILITY-FIRST: the test fake is fully self-contained — a
        // capability-claiming stub sharing the feature-level handle type.
        // It imports NOTHING from the removable subfeature, so the
        // removal matrix stays green (the P2-07 rule).
        struct FakeGateModule;

        static FAKE_MANIFEST: ModuleManifest = ModuleManifest {
            id: "intelligence.power_idle_gate",
            name: "Fake Gate",
            version: "1.0.0",
            kind: crate::core::module_registry::ModuleKind::Subfeature,
            parent: Some("intelligence"),
            entry_struct: "FakeGateModule",
            build_enabled: true,
            runtime_enabled_by_default: true,
            removable: true,
            mandatory_deps: &[],
            optional_deps: &[],
            provides: &["intelligence.power_idle_gate"],
            ui_slots: &[],
        };

        #[async_trait::async_trait]
        impl FeatureModule for FakeGateModule {
            fn manifest(&self) -> &'static ModuleManifest {
                &FAKE_MANIFEST
            }

            fn migrations(&self) -> Vec<ModuleMigration> {
                Vec::new()
            }

            async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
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
                _enabled: bool,
                _ctx: &ModuleContext,
            ) -> Result<(), ModuleError> {
                Ok(())
            }

            fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
                Some(Arc::new(IntelligenceGateHandle {
                    gate: Arc::new(GateLock::new()),
                }) as Arc<dyn DomainCapability>)
            }
        }

        let mut hub = IntelligenceManager::new();
        hub.init(&ctx).await.expect("init");
        hub.attach_child(Box::new(FakeGateModule))
            .expect("attach");
        let gate = hub.gate_handle().expect("gate child present");

        // The combined rule: in the headless sandbox UPower and the idle
        // service are BOTH unavailable (Unknown), so the idle rule blocks
        // conservatively — exactly the PSD 7 default posture.
        let blocked = hub.try_start_background_scan().expect_err("blocked");
        assert_eq!(blocked, BackgroundBlocked::NotIdle);

        // The gate itself still works when driven directly.
        let background = gate.gate.try_background().expect("background");
        assert!(gate.gate.try_background().is_none(), "concurrency = 1");
        let generation = background.generation();
        let interactive = gate.gate.interactive_acquire();
        assert!(gate.gate.background_preempted(generation), "immediate preemption");
        drop(interactive);
        drop(background);
        assert!(gate.gate.is_idle());

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn without_gate_child_reports_nogate() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-intel-nogate-{}-{n}",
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
        let _ctx = manager.module_context();

        let hub = IntelligenceManager::new();
        let blocked = hub.try_start_background_scan().expect_err("no gate");
        assert_eq!(blocked, BackgroundBlocked::NoGate);
        let _ = std::fs::remove_dir_all(&root);
    }

}
