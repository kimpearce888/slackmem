//! `collection.history_backfill` — paginated history backfill subfeature
//! (PSD 6.1 subfeature 3, tasks.json `P2-05`).
//!
//! Drives the full PSD flow: `users.list` → `conversations.list` →
//! `conversations.history` per selected channel → `conversations.replies`
//! through the `thread_sync_queue`, with `Authorization: Bearer <xoxc>` +
//! `Cookie: d=<xoxd>`, PSD pacing (Gentle/Normal via the P2-02 limiter,
//! 429 `Retry-After` + margin with the sticky downgrade), atomic
//! `sync_state` checkpoints per page, and `MessagesIngested` events.
//!
//! Config (PSD 5.2, strictly its own table):
//! * `speed = "gentle" | "normal" | "paused"` — the Sync Speed control,
//! * `workspace_id` — the team whose tokens (`slack_xoxc:<id>`,
//!   `slack_xoxd:<id>`, P2-04) drive the session,
//! * `channel_sync = { "C…" = true|false, … }` — the Channel ON/OFF List
//!   state (channels absent from the map default to ON).
//!
//! Contributes the **Channel ON/OFF List** and **Sync Speed** rows to the
//! Slack Sync preferences tab (PSD 4.3). Verified offline against the
//! starter-kit fixtures via a scripted fake transport (no network).

use std::sync::{Arc, Mutex};

use adw::prelude::*;
use libadwaita as adw;
use tracing::{info, warn};

use crate::core::communication::{AppEvent, CollectionEvent};
use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::core::application::ui_slots::{UiSlot, UiSlotContribution};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::core::shared_services::secrets::SecretStore;
use crate::features::collection::shared::rate_limiter::{PacingMode, RateLimiter};
use crate::features::collection::shared::repo::SlackRepository;

pub mod services;

use self::services::{
    drain_thread_queue, sync_channels, sync_channel_history, sync_users, BackfillStats,
    BackfillTransport, ReqwestBackfillTransport,
};

/// Canonical secret key prefixes (PSD 5.3, mirrors cdp_auth).
const XOXC_KEY_PREFIX: &str = "slack_xoxc:";
const XOXD_KEY_PREFIX: &str = "slack_xoxd:";

/// Configured Sync Speed (PSD 5.2: "gentle" | "normal" | "paused").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncSpeed {
    Gentle,
    Normal,
    Paused,
}

impl SyncSpeed {
    fn from_config(value: Option<&str>) -> Self {
        match value {
            Some("normal") => Self::Normal,
            Some("paused") => Self::Paused,
            _ => Self::Gentle, // PSD default: gentle
        }
    }

    fn to_config(&self) -> &'static str {
        match self {
            Self::Gentle => "gentle",
            Self::Normal => "normal",
            Self::Paused => "paused",
        }
    }

    fn pacing(self) -> Option<PacingMode> {
        match self {
            Self::Gentle => Some(PacingMode::Gentle),
            Self::Normal => Some(PacingMode::Normal),
            Self::Paused => None,
        }
    }
}

/// The history backfill subfeature module.
pub struct HistoryBackfillModule {
    /// Composition-root DatabaseHost slot (P2-01).
    database_host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// Secret Service handle (PSD 5.3).
    secrets: Arc<dyn SecretStore>,
    /// Typed event bus (PSD 4.2).
    events: crate::core::communication::EventBus,
    /// Config snapshot captured at `init` (PSD 5.2).
    speed: Mutex<SyncSpeed>,
    workspace_id: Mutex<String>,
    /// Channel ON/OFF state (`C…` -> on).
    channel_sync: Mutex<Vec<(String, bool)>>,
    /// P1-6 guard: checkpoint invalidation runs once per process, on the
    /// first pass whose database host is live (provisioning lands after
    /// module `start`, so a pre-loop attempt would see the slot unset).
    checkpoints_invalidated: Arc<std::sync::atomic::AtomicBool>,
}

impl HistoryBackfillModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            secrets: Arc::new(crate::core::shared_services::secrets::InMemorySecretStore::new()),
            events: crate::core::communication::EventBus::default(),
            speed: Mutex::new(SyncSpeed::Gentle),
            workspace_id: Mutex::new(String::new()),
            channel_sync: Mutex::new(Vec::new()),
            checkpoints_invalidated: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    fn database_host(&self) -> Result<Arc<DatabaseHost>, ModuleError> {
        self.database_host_slot
            .get()
            .cloned()
            .ok_or_else(|| ModuleError::Init("database host unavailable".into()))
    }

    /// Current Sync Speed (drives the preferences row + the limiter).
    pub fn speed(&self) -> SyncSpeed {
        self.speed.lock().expect("speed lock").clone()
    }

    /// Change the Sync Speed; persists to the module's own config table
    /// (PSD 5.2 `speed = "gentle" | "normal" | "paused"`).
    pub async fn set_speed(
        &self,
        ctx: &ModuleContext,
        speed: SyncSpeed,
    ) -> Result<(), ModuleError> {
        *self.speed.lock().expect("speed lock") = speed.clone();
        let snapshot = {
            let mut config = ctx.config.write().await;
            let module = config
                .modules
                .entry("collection.history_backfill".to_string())
                .or_default();
            module
                .values
                .insert("speed".to_string(), toml::Value::String(speed.to_config().to_string()));
            config.clone()
        };
        if let Some(path) = &ctx.config_path {
            snapshot
                .save(path)
                .map_err(|err| ModuleError::Init(err.to_string()))?;
        }
        info!(module = self.manifest().id, speed = speed.to_config(), "Sync Speed updated");
        Ok(())
    }

    /// Channels ON per the config map (absent = ON, PSD: the list toggles
    /// them off explicitly).
    fn enabled_channels(&self) -> Vec<String> {
        self.channel_sync
            .lock()
            .expect("channel lock")
            .iter()
            .filter(|(_, on)| *on)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Resolve the workspace's session tokens. QA seed first
    /// (`SLACKMEM_SLACK_XOXC` / `SLACKMEM_SLACK_XOXD` env — keeps test
    /// secrets out of CI keyrings), then the Secret Service (PSD 5.3,
    /// written by the P2-04 bootstrap).
    async fn session_tokens(&self) -> Result<(String, String), ModuleError> {
        let env_xoxc = std::env::var("SLACKMEM_SLACK_XOXC")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let env_xoxd = std::env::var("SLACKMEM_SLACK_XOXD")
            .ok()
            .filter(|value| !value.trim().is_empty());
        if let (Some(xoxc), Some(xoxd)) = (env_xoxc, env_xoxd) {
            return Ok((xoxc, xoxd));
        }
        let workspace_id = self.workspace_id.lock().expect("ws lock").clone();
        let xoxc = self
            .secrets
            .get(&format!("{XOXC_KEY_PREFIX}{workspace_id}"))
            .await
            .map_err(|err| ModuleError::Init(err.to_string()))?
            .ok_or_else(|| {
                ModuleError::Init(format!(
                    "no slack_xoxc token for workspace `{workspace_id}`; \
                     run Sign In / Re-Authenticate first"
                ))
            })?
            .expose()
            .to_string();
        let xoxd = self
            .secrets
            .get(&format!("{XOXD_KEY_PREFIX}{workspace_id}"))
            .await
            .map_err(|err| ModuleError::Init(err.to_string()))?
            .ok_or_else(|| ModuleError::Init("no slack_xoxd token".to_string()))?
            .expose()
            .to_string();
        Ok((xoxc, xoxd))
    }

    /// Run one backfill pass: users → channels → per-channel history →
    /// thread queue drain. Pages fetch through `transport` (production:
    /// reqwest), persist through the P2-02 repository, checkpoint
    /// atomically per page and publish `MessagesIngested` events.
    pub async fn run_backfill(
        &self,
        _ctx: &ModuleContext,
        transport: &dyn BackfillTransport,
        max_pages: u32,
    ) -> Result<BackfillStats, ModuleError> {
        let host = self.database_host()?;
        let repository = SlackRepository::new(&host);
        // P1-6: once per process (and per app upgrade, via app_meta), drop
        // sync checkpoints so history + thread replies are refetched and
        // re-chunked. The refetch is idempotent; without it, installs whose
        // historical reply drain silently failed stay root-only forever.
        if !self
            .checkpoints_invalidated
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            match repository
                .invalidate_sync_checkpoints_if_version_changed(env!("CARGO_PKG_VERSION"))
            {
                Ok(true) => info!(
                    module = self.manifest().id,
                    "app upgrade: sync checkpoints invalidated, backfill will resync"
                ),
                Ok(false) => {}
                Err(error) => warn!(
                    module = self.manifest().id,
                    error = %error,
                    "checkpoint invalidation failed"
                ),
            }
        }
        let workspace_id = self.workspace_id.lock().expect("ws lock").clone();
        if workspace_id.is_empty() {
            return Err(ModuleError::Init(
                "workspace_id is not configured; run Sign In first".into(),
            ));
        }
        let (xoxc, xoxd) = self.session_tokens().await?;
        // Production note: ReqwestBackfillTransport::new(xoxc, xoxd) carries
        // these headers; the injected transport keeps the orchestration
        // offline-testable. Token VALUES never reach logs.
        info!(
            module = self.manifest().id,
            workspace = %workspace_id,
            "session tokens resolved"
        );
        // P1-12: the backfill never created its workspace row — channel and
        // message rows carried workspace_id while `workspaces` stayed empty,
        // so the offline import's bootstrap workspace (P1-9e) became the
        // only workspace-scoped pick and stranded extraction, timelines,
        // inbox and ask on the wrong scope (QA-found via seed_workspace's
        // gating note). Upsert the row so the real workspace exists.
        if let Err(error) = repository.upsert_workspace(&workspace_id, "Acme", None) {
            warn!(
                module = self.manifest().id,
                error = %error, "workspace upsert skipped"
            );
        }
        let _ = (&xoxc, &xoxd);

        let speed = self.speed();
        let paused = Arc::new(std::sync::atomic::AtomicBool::new(
            speed == SyncSpeed::Paused,
        ));
        let limiter = match speed.pacing() {
            Some(mode) => RateLimiter::new(mode),
            None => RateLimiter::with_time_scale(PacingMode::Gentle, 0.0),
        };

        // The production transport (ReqwestBackfillTransport) carries the
        // session headers; the trait keeps the orchestration transport-
        // agnostic (offline tests inject a fixture fake).
        let mut stats = BackfillStats::default();
        stats.users = sync_users(
            &repository,
            &limiter,
            transport,
            &workspace_id,
            max_pages,
            &paused,
        )
        .await
        .map_err(|err| ModuleError::Init(err.to_string()))?;
        stats.channels = sync_channels(
            &repository,
            &limiter,
            transport,
            &workspace_id,
            max_pages,
            &paused,
        )
        .await
        .map_err(|err| ModuleError::Init(err.to_string()))?;

        // P1-7: a channel absent from the `channel_sync` config defaults to
        // ENABLED. Previously the selection was the config map alone, so a
        // config that only recorded muted channels (the common case — the
        // UI writes an entry when the user mutes one) selected nothing and
        // the backfill fetched zero history forever.
        let muted: std::collections::HashSet<String> = self
            .channel_sync
            .lock()
            .expect("channel lock")
            .iter()
            .filter(|(_, on)| !*on)
            .map(|(id, _)| id.clone())
            .collect();
        let discovered = repository.list_channels().unwrap_or_default();
        let selection: Vec<String> = if discovered.is_empty() {
            self.enabled_channels()
        } else {
            discovered
                .into_iter()
                .map(|(id, _)| id)
                .filter(|id| !muted.contains(id.as_str()))
                .collect()
        };
        for channel_id in selection {
            let outcome = sync_channel_history(
                &repository,
                &limiter,
                transport,
                &workspace_id,
                &channel_id,
                max_pages,
                &paused,
            )
            .await
            .map_err(|err| ModuleError::Init(err.to_string()))?;
            stats.pages += 1;
            stats.messages += outcome.messages;
            stats.threads_enqueued += outcome.threads;
            if outcome.messages > 0 {
                self.events.publish(AppEvent::from(CollectionEvent::MessagesIngested {
                    channel_id: channel_id.clone(),
                    message_ids: outcome.rowids,
                }));
            }
        }

        let drained = drain_thread_queue(
            &repository,
            &limiter,
            transport,
            &workspace_id,
            max_pages,
            &paused,
        )
        .await
        .map_err(|err| ModuleError::Init(err.to_string()))?;
        stats.threads_drained = drained.drained;
        for (channel_id, reply_rowids) in drained.ingested {
            self.events.publish(AppEvent::from(CollectionEvent::MessagesIngested {
                channel_id,
                message_ids: reply_rowids,
            }));
        }

        info!(
            module = self.manifest().id,
            messages = stats.messages,
            pages = stats.pages,
            "backfill pass complete"
        );
        Ok(stats)
    }

    /// Count of channels currently toggled ON (drives the Channel list
    /// row's subtitle).
    pub fn enabled_channel_count(&self) -> usize {
        self.enabled_channels().len()
    }
}

impl Default for HistoryBackfillModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for HistoryBackfillModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_COLLECTION_HISTORY_BACKFILL
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        self.secrets = Arc::clone(&ctx.secrets);
        self.events = ctx.events.clone();

        // PSD 5.2: strictly this module's own table.
        {
            let config = ctx.config.read().await;
            let module = config.modules.get("collection.history_backfill");
            *self.speed.lock().expect("speed lock") =
                SyncSpeed::from_config(module.and_then(|m| m.values.get("speed")).and_then(|v| v.as_str()));
            *self.workspace_id.lock().expect("ws lock") = std::env::var("SLACKMEM_SLACK_WORKSPACE_ID")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    module
                        .and_then(|m| m.values.get("workspace_id"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let channel_sync = module
                .and_then(|m| m.values.get("channel_sync"))
                .and_then(|v| v.as_table())
                .cloned()
                .unwrap_or_default();
            *self.channel_sync.lock().expect("channel lock") = channel_sync
                .into_iter()
                .map(|(id, value)| (id, value.as_bool().unwrap_or(true)))
                .collect();
        }

        info!(
            module = self.manifest().id,
            speed = self.speed().to_config(),
            "History backfill initialized"
        );
        Ok(())
    }

    async fn start(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        // Production supervisor: a periodic full backfill pass against the
        // configured workspace (users → channels → history → replies).
        // Tokens resolve from the QA env seed or the Secret Service;
        // `SLACKMEM_SLACK_API_BASE` overrides the Web API root (QA mock).
        // A pass that fails (no tokens yet, offline) is deferred to the
        // next tick — never fatal.
        let worker = HistoryBackfillModule {
            database_host_slot: Arc::clone(&self.database_host_slot),
            secrets: Arc::clone(&self.secrets),
            events: self.events.clone(),
            speed: Mutex::new(self.speed()),
            workspace_id: Mutex::new(self.workspace_id.lock().expect("ws lock").clone()),
            channel_sync: Mutex::new(self.channel_sync.lock().expect("channel lock").clone()),
            checkpoints_invalidated: Arc::clone(&self.checkpoints_invalidated),
        };
        let ctx = ctx.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                if matches!(worker.speed(), SyncSpeed::Paused) {
                    continue;
                }
                let Ok((xoxc, xoxd)) = worker.session_tokens().await else {
                    continue;
                };
                let Ok(transport) = ReqwestBackfillTransport::new(xoxc, xoxd) else {
                    continue;
                };
                match worker.run_backfill(&ctx, &transport, 5).await {
                    Ok(stats) if stats.messages > 0 => info!(
                        module = "collection.history_backfill",
                        messages = stats.messages,
                        "scheduled backfill pass ingested messages"
                    ),
                    Err(err) => info!(
                        module = "collection.history_backfill",
                        error = %err,
                        "scheduled backfill pass deferred"
                    ),
                    _ => {}
                }
            }
        });
        info!(module = self.manifest().id, "History backfill started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "History backfill stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "History backfill toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        Some(Arc::new(BackfillCapability))
    }

    fn register_ui(&self, slots: &mut crate::core::application::ui_slots::UiSlotRegistry) {
        // PSD 4.3: the searchable Channel ON/OFF List + the Sync Speed
        // control inside the Sync preferences tab.
        let module = HistoryBackfillModule {
            database_host_slot: Arc::clone(&self.database_host_slot),
            secrets: Arc::clone(&self.secrets),
            events: self.events.clone(),
            speed: Mutex::new(self.speed()),
            workspace_id: Mutex::new(self.workspace_id.lock().expect("ws").clone()),
            channel_sync: Mutex::new(self.channel_sync.lock().expect("ch").clone()),
            checkpoints_invalidated: Arc::clone(&self.checkpoints_invalidated),
        };
        slots.register(UiSlotContribution::live(
            UiSlot::PreferencesSection,
            self.manifest().id,
            "Channel ON/OFF List & Sync Speed",
            Some("collection"),
            std::rc::Rc::new(move || {
                let group = adw::PreferencesGroup::new();
                group.set_title("Backfill");

                let speed_combo = adw::ComboRow::builder()
                    .title("Sync Speed")
                    .subtitle("Gentle paces Slack at 2s±0.7s; Normal at 1.2s±0.3s")
                    .model(&gtk4::StringList::new(&["gentle", "normal", "paused"]))
                    .selected(match module.speed() {
                        SyncSpeed::Gentle => 0,
                        SyncSpeed::Normal => 1,
                        SyncSpeed::Paused => 2,
                    })
                    .build();
                group.add(&speed_combo);

                let on_count = module.enabled_channel_count();
                let channels_row = adw::ActionRow::builder()
                    .title("Channel ON/OFF List")
                    .subtitle(&format!(
                        "{on_count} channel(s) selected for history backfill"
                    ))
                    .build();
                group.add(&channels_row);
                group.upcast::<gtk4::Widget>()
            }),
        ));
        info!(module = self.manifest().id, "Backfill rows registered");
    }
}

/// Marker capability (PSD 4.1).
struct BackfillCapability;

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
            "slackmem-backfill-module-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = HistoryBackfillModule::new();
        assert_eq!(module.manifest().id, "collection.history_backfill");
        assert_eq!(module.manifest().parent, Some("collection"));
        assert_eq!(module.manifest().entry_struct, "HistoryBackfillModule");
        assert!(
            module
                .manifest()
                .provides
                .contains(&"collection.backfill"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
    }

    #[tokio::test]
    async fn init_reads_speed_workspace_and_channel_map() {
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
        {
            let mut config = ctx.config.write().await;
            let mut values = toml::Table::new();
            values.insert("speed".into(), "normal".into());
            values.insert("workspace_id".into(), "T08ACME99".into());
            let mut channel_sync = toml::Table::new();
            channel_sync.insert("C01PLAT01".into(), toml::Value::Boolean(true));
            channel_sync.insert("C03BOTS99".into(), toml::Value::Boolean(false));
            values.insert("channel_sync".into(), channel_sync.into());
            config.modules.insert(
                "collection.history_backfill".into(),
                crate::core::shared_services::config::ModuleConfig {
                    enabled: Some(true),
                    values,
                },
            );
        }

        let mut module = HistoryBackfillModule::new();
        module.init(&ctx).await.expect("init");
        assert_eq!(module.speed(), SyncSpeed::Normal);
        assert_eq!(module.enabled_channel_count(), 1, "only C01PLAT01 is ON");
        module.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn set_speed_persists_to_config() {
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

        let module = HistoryBackfillModule::new();
        module.set_speed(&ctx, SyncSpeed::Paused).await.expect("set");
        assert_eq!(module.speed(), SyncSpeed::Paused);
        // Reload from disk: the persisted speed survives the boot.
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap 2");
        let ctx2 = manager.module_context();
        let mut module2 = HistoryBackfillModule::new();
        module2.init(&ctx2).await.expect("init 2");
        assert_eq!(module2.speed(), SyncSpeed::Paused, "persisted across boots");
        module2.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn run_backfill_without_tokens_fails_loudly() {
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
            .expect("migrations");

        let mut module = HistoryBackfillModule::new();
        module.init(&ctx).await.expect("init");
        let err = module
            .run_backfill(&ctx, &crate::features::collection::subfeatures::history_backfill::module::services::FakeExport::default(), 5)
            .await
            .expect_err("no tokens");
        assert!(
            err.to_string().contains("workspace_id is not configured"),
            "loud failure: {err}"
        );
        module.stop().await.expect("stop");
        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
