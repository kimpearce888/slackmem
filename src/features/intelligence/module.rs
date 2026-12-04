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

use std::time::Duration;

use tracing::{info, warn};

use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};
use crate::features::intelligence::shared::IntelligenceGateHandle;
use crate::features::intelligence::shared::ExtractorHandle;
use crate::features::intelligence::shared::{battery, idle};
use crate::features::intelligence::shared::settled;

/// Configuration keys of the Intelligence preferences tab (PSD 5.2). The
/// `settings.intelligence` module OWNS the table; the scheduler only
/// reads it (write exclusivity stays with the owning module).
const KNOBS_TABLE: &str = "settings.intelligence";

/// One scheduling snapshot read from `[modules."settings.intelligence"]`.
struct ScanKnobs {
    kinds: Vec<&'static str>,
    casual_chatter_filter: bool,
    scan_on_battery: bool,
    idle_gate: bool,
    wait_after_reply_secs: i64,
}

impl Default for ScanKnobs {
    fn default() -> Self {
        Self {
            kinds: vec!["decision", "action_item", "risk", "open_question"],
            casual_chatter_filter: true,
            scan_on_battery: false,
            idle_gate: true,
            wait_after_reply_secs: 30,
        }
    }
}

async fn read_knobs(config: &tokio::sync::RwLock<crate::core::shared_services::config::SlackMemConfig>) -> ScanKnobs {
    let config = config.read().await;
    let Some(module) = config.modules.get(KNOBS_TABLE) else {
        return ScanKnobs::default();
    };
    let get_bool = |key: &str, default: bool| {
        module
            .values
            .get(key)
            .and_then(|value| value.as_bool())
            .unwrap_or(default)
    };
    let mut knobs = ScanKnobs {
        casual_chatter_filter: get_bool("casual_chatter_filter", true),
        scan_on_battery: get_bool("scan_on_battery", false),
        idle_gate: get_bool("idle_gate", true),
        wait_after_reply_secs: module
            .values
            .get("wait_after_reply_secs")
            .and_then(|value| value.as_integer())
            .unwrap_or(30),
        kinds: Vec::new(),
    };
    let push = |knobs: &mut ScanKnobs, key: &'static str, kind: &'static str| {
        if get_bool(key, true) {
            knobs.kinds.push(kind);
        }
    };
    push(&mut knobs, "extract_decisions", "decision");
    push(&mut knobs, "extract_action_items", "action_item");
    push(&mut knobs, "extract_risks", "risk");
    push(&mut knobs, "extract_open_questions", "open_question");
    knobs
}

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

    /// The attached extractor child, through the PSD 4.1 capability
    /// downcast (`shared::ExtractorHandle`).
    fn extractor_handle(&self) -> Option<ExtractorHandle> {
        for module in self.children.children() {
            if !module
                .manifest()
                .provides
                .contains(&"intelligence.knowledge_extractor")
            {
                continue;
            }
            let Some(capability) = module.domain_capability() else {
                continue;
            };
            let any: Arc<dyn std::any::Any + Send + Sync> = capability;
            if let Ok(handle) = Arc::clone(&any).downcast::<ExtractorHandle>() {
                return Some((*handle).clone());
            }
        }
        None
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

    async fn start(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        // Production scheduler (PSD 7): every 20 s, read the user's
        // Intelligence toggles, apply the power/idle rules and the
        // concurrency-1 gate, then scan every settled thread through the
        // extractor child. Everything resolves through Arc'd capability
        // handles — the loop never touches `self`.
        let gate = self.gate_handle();
        let extractor = self.extractor_handle();
        let host_slot = Arc::clone(&ctx.database_host_slot);
        let config = Arc::clone(&ctx.config);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(20));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Per-thread extraction watermarks (activity → last extracted).
            // Settled threads never change in a quiet workspace; without
            // this, every tick re-extracts and supersedes the same items
            // forever (QA s0n: 12 generations / 48 rows in five minutes,
            // each generation re-opening resolved states). A changed
            // last_activity_ms (new replies) re-extracts as usual.
            let watermarks: std::sync::Arc<
                std::sync::Mutex<
                    std::collections::HashMap<(String, String, String), i64>,
                >,
            > = std::sync::Arc::default();
            loop {
                ticker.tick().await;
                let knobs = read_knobs(&config).await;
                if knobs.kinds.is_empty() {
                    continue;
                }
                if !knobs.scan_on_battery
                    && !battery::should_run_background(battery::upower_battery())
                {
                    continue;
                }
                if knobs.idle_gate && !idle::idle_ok_for_scan(idle::dbus_idle_seconds()) {
                    continue;
                }
                let (Some(gate), Some(extractor)) = (&gate, &extractor) else {
                    continue;
                };
                let Some(guard) = gate.gate.try_background() else {
                    continue;
                };
                let Some(host) = host_slot.get().cloned() else {
                    drop(guard);
                    continue;
                };
                let workspace: Option<String> = host
                    .with_connection(|connection| {
                        connection.query_row(
                            crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL,
                            [],
                            |row| row.get::<_, String>(0),
                        )
                    })
                    .ok();
                let Some(workspace) = workspace else {
                    drop(guard);
                    continue;
                };
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_millis() as i64)
                    .unwrap_or(0);
                let aggregates =
                    match settled::load_thread_aggregates(&host, &workspace) {
                        Ok(aggregates) => aggregates,
                        Err(err) => {
                            warn!(error = %err, "settled-thread discovery failed");
                            drop(guard);
                            continue;
                        }
                    };
                let kind_refs: Vec<&str> = knobs.kinds.clone();
                let min_settle_ms = knobs.wait_after_reply_secs * 1000;
                for aggregate in aggregates {
                    let settled_ok = knobs.casual_chatter_filter
                        && settled::is_settled(&aggregate, now_ms);
                    let wait_ok = now_ms - aggregate.last_activity_ms >= min_settle_ms;
                    if knobs.casual_chatter_filter && !settled_ok {
                        continue;
                    }
                    if !wait_ok {
                        continue;
                    }
                    let watermark_key = (
                        workspace.clone(),
                        aggregate.channel_id.clone(),
                        aggregate.thread_ts.clone(),
                    );
                    if watermarks
                        .lock()
                        .expect("extraction watermark lock")
                        .get(&watermark_key)
                        == Some(&aggregate.last_activity_ms)
                    {
                        continue; // unchanged thread: already extracted
                    }
                    match extractor
                        .runner
                        .extract_thread(
                            &workspace,
                            &aggregate.channel_id,
                            &aggregate.thread_ts,
                            now_ms,
                            Some(&kind_refs),
                        )
                        .await
                    {
                        Ok(accepted) => {
                            watermarks
                                .lock()
                                .expect("extraction watermark lock")
                                .insert(watermark_key, aggregate.last_activity_ms);
                            info!(
                                workspace = %workspace,
                                thread = %aggregate.thread_ts,
                                accepted,
                                "background extraction scan complete"
                            )
                        }
                        Err(err) => info!(
                            error = %err,
                            thread = %aggregate.thread_ts,
                            "extraction scan deferred"
                        ),
                    }
                }
                drop(guard);
            }
        });
        info!(
            module = self.manifest().id,
            "Intelligence manager started (background scheduler active)"
        );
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
