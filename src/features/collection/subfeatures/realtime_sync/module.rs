//! `collection.realtime_sync` — persistent real-time WebSocket listener
//! subfeature (PSD 6.1 subfeature 4, tasks.json `P2-06`).
//!
//! One persistent WebSocket to Slack's real-time edge (production wraps
//! `tokio-tungstenite` with a 30 s ping; reconnects climb 2 s → 60 s via
//! the PSD backoff ladder). Live `message` / `message_changed` /
//! `message_deleted` / `reaction_added` / `reaction_removed` events flow
//! through the P2-02 repository and publish `CollectionEvent`s (PSD 4.2);
//! `invalid_auth` PAUSES sync and fires the desktop notification
//! (ashpd in production). Contributes the live **Sync Status Pill** to
//! the sidebar (PSD 4.3 `sidebar.status`).
//!
//! The event frame source is the [`WsSource`] trait (services) — the
//! offline suite replays `fixtures/slack/websocket_events.ndjson` through
//! the same supervisor loop the production socket uses.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use adw::prelude::*;
use libadwaita as adw;
use tracing::{info, warn};

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::core::application::ui_slots::{UiSlot, UiSlotContribution};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::core::shared_services::secrets::SecretStore;

pub mod services;

use self::services::{
    handle_event, BackoffController, CollectingNotifier, Notifier, TungsteniteSource, WsSource,
    WS_PING_INTERVAL,
};

/// Live session state driving the Sync Status Pill (PSD 4.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    /// Connected and ingesting (`hello` seen, no revocation).
    Live,
    /// Session revoked or operator-paused.
    Paused,
    /// Reconnecting after a drop.
    Reconnecting,
}

/// The realtime sync subfeature module.
pub struct RealtimeSyncModule {
    /// Composition-root DatabaseHost slot (P2-01).
    database_host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// Secret Service handle (PSD 5.3).
    secrets: Arc<dyn SecretStore>,
    /// Typed event bus (PSD 4.2).
    events: crate::core::communication::EventBus,
    /// Desktop notifier (production: ashpd; tests: collector).
    notifier: Arc<dyn Notifier>,
    /// Paused flag (invalid_auth flips it; supervisor + backfill honor it).
    paused: Arc<std::sync::atomic::AtomicBool>,
    /// Pill state.
    status: Mutex<SyncStatus>,
    workspace_id: Mutex<String>,
}

impl RealtimeSyncModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            secrets: Arc::new(crate::core::shared_services::secrets::InMemorySecretStore::new()),
            events: crate::core::communication::EventBus::default(),
            notifier: Arc::new(CollectingNotifier::default()),
            paused: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            status: Mutex::new(SyncStatus::Reconnecting),
            workspace_id: Mutex::new(String::new()),
        }
    }

    fn database_host(&self) -> Result<Arc<DatabaseHost>, ModuleError> {
        self.database_host_slot
            .get()
            .cloned()
            .ok_or_else(|| ModuleError::Init("database host unavailable".into()))
    }

    /// Current pill state.
    pub fn status(&self) -> SyncStatus {
        self.status.lock().expect("status lock").clone()
    }

    fn set_status(&self, status: SyncStatus) {
        *self.status.lock().expect("status lock") = status;
    }

    /// Whether sync is paused (revocation / operator pause).
    pub fn is_paused(&self) -> bool {
        self.paused
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Resume after a re-authentication (PSD 6.1.4: the Sign In flow
    /// un-pauses; PSD 5.2 `speed = "paused"` still gates the backfill).
    pub fn resume(&self) {
        self.paused
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.set_status(SyncStatus::Reconnecting);
    }

    /// Drive ONE supervisor cycle over a `WsSource`: read frames until the
    /// source ends, dispatching each through the shared handler. Returns
    /// the number of frames handled. The production supervisor wraps the
    /// tungstenite socket in this same loop with the PSD backoff ladder
    /// (2 s → 60 s) and a 30 s ping between frames.
    pub async fn supervise_once(
        &self,
        workspace_id: &str,
        source: &mut dyn WsSource,
    ) -> Result<usize, ModuleError> {
        let host = self.database_host()?;
        let repository = crate::features::collection::shared::repo::SlackRepository::new(&host);
        let mut handled = 0usize;

        while let Some(raw) = source.next_event().await {
            if self.is_paused() {
                warn!(
                    module = self.manifest().id,
                    "sync paused; dropping buffered frame"
                );
                continue;
            }
            match handle_event(
                workspace_id,
                &repository,
                &self.events,
                self.notifier.as_ref(),
                &self.paused,
                &raw,
            )
            .await
            {
                Ok(handled_event) => {
                    if handled_event
                        == self::services::HandledEvent::SessionRevoked
                    {
                        self.set_status(SyncStatus::Paused);
                    }
                    handled += 1;
                }
                Err(err) => {
                    warn!(
                        module = self.manifest().id,
                        error = %err,
                        "realtime event handling failed; continuing"
                    );
                }
            }
        }
        Ok(handled)
    }

    /// PSD 6.1.4: the ping interval constant surfaced for the production
    /// supervisor (tests assert it matches the PSD).
    pub fn ping_interval(&self) -> Duration {
        WS_PING_INTERVAL
    }
}

impl Default for RealtimeSyncModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for RealtimeSyncModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_COLLECTION_REALTIME_SYNC
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        self.secrets = Arc::clone(&ctx.secrets);
        self.events = ctx.events.clone();
        // Config-first, env-seeded (QA): `SLACKMEM_SLACK_WORKSPACE_ID`
        // overrides `[modules."collection.realtime_sync"] workspace_id`.
        let configured = ctx
            .config
            .read()
            .await
            .modules
            .get("collection.realtime_sync")
            .and_then(|module| module.values.get("workspace_id"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        self.workspace_id = Mutex::new(
            std::env::var("SLACKMEM_SLACK_WORKSPACE_ID")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(configured),
        );
        info!(
            module = self.manifest().id,
            "Realtime sync initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // Production supervisor: one persistent socket loop with the PSD
        // backoff ladder (2 s → 60 s). The endpoint comes from
        // `SLACKMEM_SLACK_WS_BASE` (Slack socket-mode URLs are issued by
        // `apps.connections.open`; QA points the variable at a local mock).
        // Without an endpoint the supervisor stays dormant — the pill
        // keeps reporting `Reconnecting…` exactly like a dropped session.
        if let Some(url) = std::env::var("SLACKMEM_SLACK_WS_BASE")
            .ok()
            .filter(|value| !value.trim().is_empty())
        {
            let supervisor = RealtimeSyncModule {
                database_host_slot: Arc::clone(&self.database_host_slot),
                secrets: Arc::clone(&self.secrets),
                events: self.events.clone(),
                notifier: Arc::clone(&self.notifier),
                paused: Arc::clone(&self.paused),
                status: Mutex::new(self.status()),
                workspace_id: Mutex::new(self.workspace_id.lock().expect("ws").clone()),
            };
            let workspace = self.workspace_id.lock().expect("ws").clone();
            tokio::spawn(async move {
                let mut backoff = BackoffController::default();
                loop {
                    if supervisor.is_paused() {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    match TungsteniteSource::connect(&url).await {
                        Ok(mut source) => {
                            supervisor.set_status(SyncStatus::Live);
                            backoff.reset();
                            match supervisor.supervise_once(&workspace, &mut source).await {
                                Ok(frames) => info!(
                                    module = "collection.realtime_sync",
                                    frames,
                                    "rtm stream ended; reconnecting"
                                ),
                                Err(err) => warn!(
                                    module = "collection.realtime_sync",
                                    error = %err,
                                    "rtm supervisor cycle failed"
                                ),
                            }
                        }
                        Err(err) => warn!(
                            module = "collection.realtime_sync",
                            error = %err,
                            "rtm connect failed; backing off"
                        ),
                    }
                    supervisor.set_status(SyncStatus::Reconnecting);
                    tokio::time::sleep(Duration::from_millis(backoff.next_delay_ms())).await;
                }
            });
        }
        info!(module = self.manifest().id, "Realtime sync started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Realtime sync stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Realtime sync toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        Some(Arc::new(RealtimeCapability))
    }

    fn register_ui(&self, slots: &mut crate::core::application::ui_slots::UiSlotRegistry) {
        // PSD 4.3: the live Sync Status Pill in the sidebar status card.
        let module = RealtimeSyncModule {
            database_host_slot: Arc::clone(&self.database_host_slot),
            secrets: Arc::clone(&self.secrets),
            events: self.events.clone(),
            notifier: Arc::clone(&self.notifier),
            paused: Arc::clone(&self.paused),
            status: Mutex::new(self.status()),
            workspace_id: Mutex::new(self.workspace_id.lock().expect("ws").clone()),
        };
        slots.register(UiSlotContribution::live(
            UiSlot::SidebarStatus,
            self.manifest().id,
            "Sync Status",
            None,
            std::rc::Rc::new(move || {
                let row = adw::ActionRow::builder()
                    .title("Slack Sync")
                    .subtitle(match module.status() {
                        SyncStatus::Live => "Live — ingesting real-time events",
                        SyncStatus::Paused => "Paused — session revoked; sign in again",
                        SyncStatus::Reconnecting => "Reconnecting…",
                    })
                    .build();
                let dot = gtk4::Label::new(Some(match module.status() {
                    SyncStatus::Live => "●",
                    SyncStatus::Paused => "⏸",
                    SyncStatus::Reconnecting => "↻",
                }));
                dot.add_css_class("dim-label");
                row.add_suffix(&dot);
                row.upcast::<gtk4::Widget>()
            }),
        ));
        info!(module = self.manifest().id, "Sync Status Pill registered");
    }
}

/// Marker capability (PSD 4.1).
struct RealtimeCapability;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-realtime-module-{}-{n}",
            std::process::id()
        ))
    }

    /// Fixture replay source (services' WsSource over the ndjson lines).
    struct FixtureSource {
        lines: std::collections::VecDeque<String>,
    }

    impl FixtureSource {
        fn fixture() -> Self {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/slack/websocket_events.ndjson");
            Self {
                lines: std::fs::read_to_string(path)
                    .expect("fixture readable")
                    .lines()
                    .map(str::to_string)
                    .filter(|line| !line.trim().is_empty())
                    .collect(),
            }
        }
    }

    #[async_trait::async_trait]
    impl WsSource for FixtureSource {
        async fn next_event(&mut self) -> Option<String> {
            self.lines.pop_front()
        }
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = RealtimeSyncModule::new();
        assert_eq!(module.manifest().id, "collection.realtime_sync");
        assert_eq!(module.manifest().parent, Some("collection"));
        assert_eq!(module.manifest().entry_struct, "RealtimeSyncModule");
        assert!(
            module.manifest().provides.contains(&"collection.realtime"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(
            module.manifest().ui_slots.contains(&"sidebar.status"),
            "the Sync Status Pill slot is declared in feature.toml"
        );
        // PSD 6.1.4: 30 s ping, 2 s → 60 s backoff ladder.
        assert_eq!(module.ping_interval(), Duration::from_secs(30));
    }

    #[tokio::test]
    async fn supervisor_replays_the_full_fixture_stream() {
        let root = unique_root();
        let env = MockEnv::new(&[(
            "HOME",
            root.join("home").to_str().expect("utf8"),
        )]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations fill the host slot");

        let mut module = RealtimeSyncModule::new();
        module.init(&ctx).await.expect("init");
        assert_eq!(module.status(), SyncStatus::Reconnecting);

        // Seed the target row so the edit path has a real rowid.
        let host = module.database_host().expect("host");
        let repository =
            crate::features::collection::shared::repo::SlackRepository::new(&host);
        repository
            .upsert_messages(
                "T08ACME99",
                "C01PLAT01",
                &[crate::features::collection::shared::dto::SlackMessage {
                    ts: "1760784000.000600".to_string(),
                    text: "original".to_string(),
                    ..Default::default()
                }],
            )
            .expect("seed");

        let mut source = FixtureSource::fixture();
        let handled = module
            .supervise_once("T08ACME99", &mut source)
            .await
            .expect("supervisor");

        // All 7 frames handled (revocation included).
        assert_eq!(handled, 7);
        assert!(module.is_paused(), "invalid_auth pauses sync");
        assert_eq!(module.status(), SyncStatus::Paused, "pill shows Paused");

        // Re-auth flow: resume() flips the pill back to Reconnecting.
        module.resume();
        assert!(!module.is_paused());
        assert_eq!(module.status(), SyncStatus::Reconnecting);

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
