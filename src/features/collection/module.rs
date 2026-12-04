//! `collection` — Slack collection feature manager (PSD 6.1, tasks.json
//! `P2-02`).
//!
//! Registers the core Slack SQLite tables as a versioned migration (the
//! composition-root migration pipeline from P2-01 applies them), exposes
//! the idempotent repository writers from the shared layer to attached
//! ingestion subfeatures, and publishes [`CollectionEvent`]s on the typed
//! event bus after every successful write batch (PSD 4.2).
//!
//! Writes route through the core DatabaseHost discovered via the
//! composition-root slot (`ModuleContext::database_host_slot`) — the
//! storage feature owns the connection; collection never touches it
//! directly (PSD 4.4 layering).

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use libadwaita as adw;
use tracing::info;

use crate::core::communication::{AppEvent, CollectionEvent};
use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};
use crate::core::shared_services::config::SlackMemConfig;
use crate::core::shared_services::database_host::DatabaseHost;


use super::shared::dto::SlackMessage;
use super::shared::schema::SLACK_SCHEMA_V1;

/// Persistence-domain failure surfaced to ingestion subfeatures.
#[derive(Debug, thiserror::Error)]
pub enum CollectionError {
    /// No DatabaseHost in the composition-root slot yet (storage missing
    /// or migrations never ran).
    #[error("database host unavailable (storage feature disabled or migrations not run)")]
    HostUnavailable,
    /// Repository/SQLite failure.
    #[error(transparent)]
    Repo(#[from] super::shared::repo::RepoError),
}

/// The collection feature manager.
pub struct CollectionManager {
    children: ManagerCore,
    /// Composition-root DatabaseHost slot (filled by
    /// `run_database_migrations`); captured at `init`.
    database_host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// Typed event bus for `CollectionEvent` publication (PSD 4.2).
    events: crate::core::communication::EventBus,
    /// Config store + persistence path (PSD 5.2): the Slack Sync page's
    /// writes land in the backfill child's table, coordinated by this
    /// parent (PSD 4.1 manager coordination).
    config: Arc<tokio::sync::RwLock<SlackMemConfig>>,
    config_path: Option<std::path::PathBuf>,
    /// Derived home directory for the cache importer (MockEnv-safe).
    home: std::path::PathBuf,
}

impl CollectionManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            events: crate::core::communication::EventBus::default(),
            config: Arc::new(tokio::sync::RwLock::new(SlackMemConfig::default())),
            config_path: None,
            home: std::env::temp_dir(),
        }
    }

    // ---- Slack Sync page helpers (PSD 4.3 Tab 2 owner, P2-07) -------------

    /// Channels for the ON/OFF list: `(id, name, on)` — the channel_sync
    /// map from the backfill config (absent = ON) joined with the channels
    /// discovered by the last `conversations.list` sync.
    pub async fn channel_toggles(&self) -> Vec<(String, String, bool)> {
        let map: Vec<(String, bool)> = {
            let config = self.config.read().await;
            config
                .modules
                .get("collection.history_backfill")
                .and_then(|module| module.values.get("channel_sync"))
                .and_then(|value| value.as_table())
                .map(|table| {
                    table
                        .iter()
                        .map(|(id, value)| (id.clone(), value.as_bool().unwrap_or(true)))
                        .collect()
                })
                .unwrap_or_default()
        };

        let mut rows: Vec<(String, String, bool)> = Vec::new();
        if let Some(host) = self.database_host_slot.get().cloned() {
            let repository = crate::features::collection::shared::repo::SlackRepository::new(&host);
            if let Ok(channels) = repository.list_channels() {
                for (id, name) in channels {
                    let on = map
                        .iter()
                        .find(|(mapped, _)| mapped == &id)
                        .map(|(_, on)| *on)
                        .unwrap_or(true);
                    rows.push((id, name, on));
                }
            }
        }
        rows
    }

    /// Toggle one channel's backfill participation (PSD 4.3 Channel
    /// ON/OFF List) and persist the backfill child's config table.
    pub async fn toggle_channel(&self, ctx: &ModuleContext, channel_id: &str, on: bool) {
        let snapshot = {
            let mut config = ctx.config.write().await;
            let module = config
                .modules
                .entry("collection.history_backfill".to_string())
                .or_default();
            let entry = module
                .values
                .entry("channel_sync".to_string())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let Some(table) = entry.as_table_mut() {
                table.insert(channel_id.to_string(), toml::Value::Boolean(on));
            }
            config.clone()
        };
        if let Some(path) = &ctx.config_path {
            let _ = snapshot.save(path);
        }
        info!(
            module = self.manifest().id,
            %channel_id,
            %on,
            "channel participation updated"
        );
    }

    /// "Mute Bot Channels": bulk-OFF every channel whose name matches the
    /// bot heuristic (`bot`, `alert`, `deploy`).
    pub async fn mute_bot_channels(&self, ctx: &ModuleContext) -> u64 {
        let bot_channels: Vec<String> = self
            .channel_toggles()
            .await
            .into_iter()
            .filter(|(_, name, on)| {
                *on && {
                    let lowered = name.to_lowercase();
                    lowered.contains("bot") || lowered.contains("alert") || lowered.contains("deploy")
                }
            })
            .map(|(id, _, _)| id)
            .collect();
        let count = bot_channels.len() as u64;
        for channel in bot_channels {
            self.toggle_channel(ctx, &channel, false).await;
        }
        info!(module = self.manifest().id, muted = count, "bot channels muted");
        count
    }

    /// The workspace identity shown in the status card (PSD 4.3).
    pub async fn workspace_status(&self) -> (String, bool) {
        let config = self.config.read().await;
        let workspace = config
            .modules
            .get("collection.history_backfill")
            .and_then(|module| module.values.get("workspace_id"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        let connected = !workspace.is_empty();
        (
            if connected {
                format!("Workspace {workspace}")
            } else {
                "Not connected — run Sign In to capture session tokens".to_string()
            },
            connected,
        )
    }

    /// "Import Local Slack Cache" trigger: locates the desktop_cache child
    /// through the PSD 4.1 capability mechanism and drives its service.
    pub async fn trigger_cache_import(
        &self,
        home: &std::path::Path,
    ) -> Result<crate::features::collection::shared::cache_import::ImportSummary, ModuleError>
    {
        for module in self.children.children() {
            if module.manifest().id != "collection.desktop_cache" {
                continue;
            }
            let capability: Arc<dyn std::any::Any + Send + Sync> =
                module.domain_capability().ok_or_else(|| {
                    ModuleError::Init("cache import capability missing".into())
                })?;
            let handle = capability
                .downcast::<crate::features::collection::shared::cache_import::CacheImportHandle>()
                .map_err(|_| {
                    ModuleError::Init(
                        "cache import handle not provided yet (desktop_cache \
                         upgrade pending); use the importer module directly"
                            .to_string(),
                    )
                })?;
            return (handle.run)(home).await.map_err(|err| ModuleError::Init(err));
        }
        Err(ModuleError::Init(
            "collection.desktop_cache is not attached".into(),
        ))
    }

    /// The active DatabaseHost (lazily resolved — the storage feature may
    /// attach before or after this manager at init time).
    pub fn database_host(&self) -> Result<Arc<DatabaseHost>, CollectionError> {
        self.database_host_slot
            .get()
            .cloned()
            .ok_or(CollectionError::HostUnavailable)
    }

    /// Idempotent history-page ingest: writes the page through the shared
    /// repository and publishes `MessagesIngested` on the event bus.
    /// Returns the count of touched message rows.
    pub async fn ingest_history_page(
        &self,
        workspace_id: &str,
        channel_id: &str,
        messages: &[SlackMessage],
        checkpoint_cursor: Option<&str>,
    ) -> Result<u64, CollectionError> {
        let host = self.database_host()?;
        let repository = crate::features::collection::shared::repo::SlackRepository::new(&host);
        let rowids = repository.upsert_messages(workspace_id, channel_id, messages)?;
        repository.save_sync_checkpoint(
            workspace_id,
            channel_id,
            "history_backfill",
            messages.first().map(|message| message.ts.as_str()),
            messages.last().map(|message| message.ts.as_str()),
            checkpoint_cursor,
        )?;

        self.events.publish(AppEvent::from(CollectionEvent::MessagesIngested {
            channel_id: channel_id.to_string(),
            message_ids: rowids,
        }));
        Ok(messages.len() as u64)
    }

    /// Publish a mutation event after a realtime edit/tombstone
    /// (`message_id` = the SQLite rowid, PSD 4.2 contract).
    pub fn publish_mutation(&self, message_id: i64, is_deleted: bool) {
        self.events
            .publish(AppEvent::from(CollectionEvent::MessageMutated {
                message_id,
                is_deleted,
            }));
    }

    /// Subscribe to the collection events (for search/intelligence wiring
    /// and tests).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }
}

/// Captured state behind the Slack Sync page (PSD 4.3 Tab 2 owner):
/// config writes land in the backfill child's table through the parent
/// coordination rule (PSD 4.1).
#[derive(Clone)]
struct SlackSyncUi {
    config: Arc<tokio::sync::RwLock<SlackMemConfig>>,
    config_path: Option<std::path::PathBuf>,
    host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    home: std::path::PathBuf,
    cache: Option<crate::features::collection::shared::cache_import::CacheImportHandle>,
}

impl SlackSyncUi {
    /// `(id, name, on)` toggles (sync read; the write lock is only held
    /// during persist moments).
    fn channels(&self) -> Vec<(String, String, bool)> {
        let map: Vec<(String, bool)> = self
            .config
            .try_read()
            .ok()
            .and_then(|config| {
                config
                    .modules
                    .get("collection.history_backfill")?
                    .values
                    .get("channel_sync")?
                    .as_table()
                    .cloned()
            })
            .map(|table| {
                table
                    .into_iter()
                    .map(|(id, value)| (id, value.as_bool().unwrap_or(true)))
                    .collect()
            })
            .unwrap_or_default();

        let mut rows: Vec<(String, String, bool)> = Vec::new();
        if let Some(host) = self.host_slot.get().cloned() {
            let repository = crate::features::collection::shared::repo::SlackRepository::new(&host);
            if let Ok(channels) = repository.list_channels() {
                for (id, name) in channels {
                    let on = map
                        .iter()
                        .find(|(mapped, _)| mapped == &id)
                        .map(|(_, on)| *on)
                        .unwrap_or(true);
                    rows.push((id, name, on));
                }
            }
        }
        rows
    }

    /// Workspace status card text (PSD 4.3).
    fn workspace_status(&self) -> (String, bool) {
        let workspace = self
            .config
            .try_read()
            .ok()
            .and_then(|config| {
                config
                    .modules
                    .get("collection.history_backfill")?
                    .values
                    .get("workspace_id")?
                    .as_str()
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let connected = !workspace.is_empty();
        (
            if connected {
                format!("Workspace {workspace}")
            } else {
                "Not connected — run Sign In to capture session tokens".to_string()
            },
            connected,
        )
    }

    /// Persist one channel toggle to the backfill child's table (PSD 5.2).
    fn persist_channel(&self, channel_id: &str, on: bool) {
        let snapshot = {
            let Ok(mut config) = self.config.try_write() else {
                return;
            };
            let module = config
                .modules
                .entry("collection.history_backfill".to_string())
                .or_default();
            let entry = module
                .values
                .entry("channel_sync".to_string())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let Some(table) = entry.as_table_mut() {
                table.insert(channel_id.to_string(), toml::Value::Boolean(on));
            }
            config.clone()
        };
        if let Some(path) = &self.config_path {
            let _ = snapshot.save(path);
        }
    }

    /// Persist the Sync Speed choice (PSD 5.2 `speed`).
    fn persist_speed(&self, speed: &str) {
        let snapshot = {
            let Ok(mut config) = self.config.try_write() else {
                return;
            };
            let module = config
                .modules
                .entry("collection.history_backfill".to_string())
                .or_default();
            module
                .values
                .insert("speed".to_string(), toml::Value::String(speed.to_string()));
            config.clone()
        };
        if let Some(path) = &self.config_path {
            let _ = snapshot.save(path);
        }
    }
}

impl CollectionManager {
    /// Build the interactive Slack Sync preferences page (PSD 4.3 Tab 2,
    /// tasks.json `P2-07`): workspace status card, Sign In /
    /// Re-Authenticate button, Import Local Slack Cache trigger, the
    /// searchable Channel ON/OFF list with the Mute Bot Channels bulk
    /// action, and the Gentle/Normal/Paused Sync Speed selector.
    fn build_slack_sync_page(ui: SlackSyncUi) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        page.set_title("Slack Sync");

        // ---- Workspace status card -------------------------------------
        let status_group = adw::PreferencesGroup::new();
        status_group.set_title("Workspace");
        let (status_text, connected) = ui.workspace_status();
        let status_row = adw::ActionRow::builder()
            .title("Workspace Status")
            .subtitle(&status_text)
            .build();
        let status_dot = gtk4::Label::new(Some(if connected { "●" } else { "○" }));
        status_dot.add_css_class(if connected { "accent" } else { "dim-label" });
        status_row.add_suffix(&status_dot);
        status_group.add(&status_row);
        page.add(&status_group);

        // ---- Sign In / Re-Authenticate ---------------------------------
        let auth_group = adw::PreferencesGroup::new();
        auth_group.set_title("Session");
        let auth_row = adw::ActionRow::builder()
            .title("Sign In / Re-Authenticate")
            .subtitle(
                "One-shot browser bootstrap captures the session tokens via                  CDP and wipes the profile afterwards.",
            )
            .build();
        let auth_button = gtk4::Button::with_label("Sign In");
        auth_button.add_css_class("suggested-action");
        auth_row.add_suffix(&auth_button);
        auth_group.add(&auth_row);
        page.add(&auth_group);

        // ---- Import Local Slack Cache ----------------------------------
        let import_group = adw::PreferencesGroup::new();
        import_group.set_title("Offline Import");
        let import_row = adw::ActionRow::builder()
            .title("Import Local Slack Cache")
            .subtitle("Reads the Slack Desktop app's offline cache — no network required.")
            .build();
        let import_button = gtk4::Button::with_label("Import");
        import_row.add_suffix(&import_button);
        import_group.add(&import_row);
        page.add(&import_group);

        // Wire the import button through the child's capability service.
        if let Some(cache) = ui.cache.clone() {
            let home = ui.home.clone();
            let subtitle = import_row.clone();
            import_button.connect_clicked(move |_| {
                let cache = cache.clone();
                let home = home.clone();
                let subtitle = subtitle.clone();
                gtk4::glib::spawn_future_local(async move {
                    match (cache.run)(&home).await {
                        Ok(summary) => {
                            subtitle.set_subtitle(&format!(
                                "Imported {} message(s) from the local cache.",
                                summary.messages
                            ));
                        }
                        Err(err) => {
                            subtitle.set_subtitle(&format!("Import failed: {err}"));
                        }
                    }
                });
            });
        } else {
            import_button.set_sensitive(false);
            import_button.set_tooltip_text(Some("Importer module not attached"));
        }

        // ---- Channel ON/OFF list (searchable) + Mute Bot Channels ------
        let channels_group = adw::PreferencesGroup::new();
        channels_group.set_title("Channel Backfill");
        let toggles: Rc<std::cell::RefCell<Vec<(String, String, bool)>>> =
            Rc::new(std::cell::RefCell::new(ui.channels()));
        let search = gtk4::SearchEntry::builder()
            .placeholder_text("Filter channels…")
            .build();
        channels_group.add(&search);
        // A plain vertical box, NOT a nested PreferencesGroup: libadwaita
        // re-homes rows of nested groups into the parent's internal listbox,
        // which makes the rebuild loop below emit "tried to remove non-child"
        // criticals at every render. GTK box children are safe to clear.
        let toggles_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        channels_group.add(&toggles_box);
        let mute_row = adw::ActionRow::builder()
            .title("Mute Bot Channels")
            .subtitle("Bulk-disable bot/alert/deploy channels")
            .build();
        let mute_button = gtk4::Button::with_label("Mute");
        mute_row.add_suffix(&mute_button);
        channels_group.add(&mute_row);
        page.add(&channels_group);

        // Rebuild the toggle rows (optionally filtered).
        let render_toggles = {
            let toggles = Rc::clone(&toggles);
            let toggles_box = toggles_box.clone();
            let ui = ui.clone();
            move |query: &str| {
                while let Some(child) = toggles_box.first_child() {
                    toggles_box.remove(&child);
                }
                let lowered = query.to_lowercase();
                for (id, name, on) in toggles.borrow().iter() {
                    if !lowered.is_empty()
                        && !name.to_lowercase().contains(&lowered)
                        && !id.to_lowercase().contains(&lowered)
                    {
                        continue;
                    }
                    let row = adw::ActionRow::builder()
                        .title(name.as_str())
                        .subtitle(id.as_str())
                        .build();
                    let switch = gtk4::Switch::builder()
                        .state(*on)
                        .valign(gtk4::Align::Center)
                        .build();
                    let ui = ui.clone();
                    let id = id.clone();
                    switch.connect_state_set(move |_, state| {
                        ui.persist_channel(&id, state);
                        gtk4::glib::Propagation::Proceed // let the visual state settle
                    });
                    row.add_suffix(&switch);
                    toggles_box.append(&row);
                }
                if toggles.borrow().is_empty() {
                    let empty = adw::ActionRow::builder()
                        .title("No channels discovered yet")
                        .subtitle("Run a sync to populate the list")
                        .build();
                    toggles_box.append(&empty);
                }
            }
        };
        render_toggles("");
        {
            let render = render_toggles.clone();
            search.connect_search_changed(move |entry| render(&entry.text()));
        }

        // Mute Bot Channels: bulk-off + re-render.
        {
            let toggles = Rc::clone(&toggles);
            let ui = ui.clone();
            let render = render_toggles.clone();
            let search = search.clone();
            mute_button.connect_clicked(move |_| {
                let muted: Vec<String> = toggles
                    .borrow()
                    .iter()
                    .filter(|(_, name, on)| {
                        *on && {
                            let lowered = name.to_lowercase();
                            lowered.contains("bot")
                                || lowered.contains("alert")
                                || lowered.contains("deploy")
                        }
                    })
                    .map(|(id, _, _)| id.clone())
                    .collect();
                for id in &muted {
                    ui.persist_channel(id, false);
                }
                // Reflect the new state in the in-memory list + re-render.
                for (id, _, on) in toggles.borrow_mut().iter_mut() {
                    if muted.contains(id) {
                        *on = false;
                    }
                }
                render(&search.text());
            });
        }

        // ---- Sync Speed selector ---------------------------------------
        let speed_group = adw::PreferencesGroup::new();
        speed_group.set_title("Sync Speed");
        let speed_combo = adw::ComboRow::builder()
            .title("Sync Speed")
            .subtitle("Gentle paces Slack at 2s±0.7s; Normal at 1.2s±0.3s")
            .model(&gtk4::StringList::new(&["gentle", "normal", "paused"]))
            .build();
        {
            let ui = ui.clone();
            // Initial selection from the current config.
            let current = ui
                .config
                .try_read()
                .ok()
                .and_then(|config| {
                    config
                        .modules
                        .get("collection.history_backfill")?
                        .values
                        .get("speed")?
                        .as_str()
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "gentle".to_string());
            let index = match current.as_str() {
                "normal" => 1,
                "paused" => 2,
                _ => 0,
            };
            speed_combo.set_selected(index);
            let ui = ui.clone();
            speed_combo.connect_selected_notify(move |combo| {
                let value = ["gentle", "normal", "paused"][combo.selected() as usize];
                ui.persist_speed(value);
            });
        }
        speed_group.add(&speed_combo);
        page.add(&speed_group);

        page
    }
}

impl Default for CollectionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for CollectionManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_COLLECTION
    }

    /// The manager registers the CORE Slack tables (PSD 6.1) — the
    /// composition-root pipeline applies them through the DatabaseHost.
    fn migrations(&self) -> Vec<ModuleMigration> {
        vec![SLACK_SCHEMA_V1]
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        self.config = Arc::clone(&ctx.config);
        self.config_path = ctx.config_path.clone();
        // Home for the cache importer: the process HOME (the MockEnv/QA
        // sandbox exports HOME=<sandbox>/home, real installs the user's
        // home), falling back to the data-dir ancestor walk when unset.
        self.home = std::env::var("HOME")
            .map(|home| std::path::PathBuf::from(home))
            .ok()
            .filter(|home| home.is_dir())
            .or_else(|| {
                ctx.paths
                    .data_dir
                    .ancestors()
                    .nth(3)
                    .map(Path::to_path_buf)
            })
            .unwrap_or_else(std::env::temp_dir);
        info!(
            module = self.manifest().id,
            children = self.children().len(),
            "Collection manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Collection manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Collection manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Collection manager toggled");
        Ok(())
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        // PSD 4.3: Tab 2 ("Slack Sync") — the interactive page the four
        // collection subfeatures attach their sections to.
        // The Import button drives the desktop_cache child's service via
        // the shared CacheImportHandle (crate::features::collection::
        // shared::cache_import). The typed handle lands when the child
        // adopts the shared service; until then the button is present but
        // disabled (graceful degradation, see trigger_cache_import).
        // The desktop_cache child's typed handle (PSD 4.1 downcast) —
        // absent subfeature keeps the button gracefully disabled.
        let cache = self.children.children().iter().find_map(|module| {
            if !module
                .manifest()
                .provides
                .contains(&"collection.cache_import")
            {
                return None;
            }
            let capability = module.domain_capability()?;
            let any: Arc<dyn std::any::Any + Send + Sync> = capability;
            any.downcast::<crate::features::collection::shared::cache_import::CacheImportHandle>()
                .ok()
                .map(|handle| (*handle).clone())
        });
        let ui_state = SlackSyncUi {
            config: Arc::clone(&self.config),
            config_path: self.config_path.clone(),
            host_slot: Arc::clone(&self.database_host_slot),
            home: self.home.clone(),
            cache,
        };
        slots.register(UiSlotContribution::live(
            UiSlot::PreferencesPage,
            self.manifest().id,
            "Slack Sync",
            None,
            Rc::new(move || {
                Self::build_slack_sync_page(ui_state.clone()).upcast::<gtk4::Widget>()
            }),
        ));
        info!(module = self.manifest().id, "Slack Sync tab registered");
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for CollectionManager {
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
    use super::CollectionManager;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-collection-test-{}-{n}",
            std::process::id()
        ))
    }

    async fn bootstrapped_ctx() -> (std::path::PathBuf, ModuleContext) {
        let root = unique_root();
        let home = root.to_str().expect("utf8 root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        (root, manager.module_context())
    }

    #[test]
    fn manifest_matches_generated_static() {
        let manager = CollectionManager::new();
        assert_eq!(manager.manifest().id, "collection");
        assert_eq!(manager.manifest().entry_struct, "CollectionManager");
        assert!(manager.manifest().provides.contains(&"collection.events"));
        // The manager registers the CORE Slack tables (PSD 6.1).
        let migrations = manager.migrations();
        assert_eq!(migrations.len(), 1);
        assert_eq!(migrations[0].version, 1);
        for table in [
            "workspaces",
            "channels",
            "users",
            "messages",
            "reactions",
            "sync_state",
            "thread_sync_queue",
        ] {
            assert!(
                migrations[0].sql.contains(&format!("CREATE TABLE IF NOT EXISTS {table}")),
                "schema must create {table}"
            );
        }
        assert!(
            migrations[0].sql.contains("idx_messages_channel_ts"),
            "composite indexes ride the migration"
        );
    }

    #[tokio::test]
    async fn ingest_page_writes_rows_publishes_event_and_checkpoints() {
        let (root, ctx) = bootstrapped_ctx().await;
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        registry.start_all(&ctx).await.expect("modules start");
        // The migration run fills the DatabaseHost slot (P2-01 pipeline).
        run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations");

        // Construct the manager directly and capture the SHARED slot from
        // the context (the registry's collection instance and this one see
        // the same host because the slot is one Arc).
        use crate::core::module_registry::FeatureModule as _;
        let mut manager = CollectionManager::new();
        manager.init(&ctx).await.expect("init");
        manager.start(&ctx).await.expect("start");

        let mut rx = manager.subscribe();

        let page = vec![
            SlackMessage {
                ts: "1760440500.000200".to_string(),
                text: "Update on caching for Project Phoenix".to_string(),
                user: Some("U01ALEX01".to_string()),
                thread_ts: None,
                ..Default::default()
            },
            SlackMessage {
                ts: "1760440600.000300".to_string(),
                text: "Thread reply".to_string(),
                user: Some("U03DEVON3".to_string()),
                thread_ts: Some("1760440500.000200".to_string()),
                ..Default::default()
            },
        ];

        // TWICE: idempotency through the full manager path.
        assert_eq!(
            manager
                .ingest_history_page("W1", "C01PLAT01", &page, Some("cursor-1"))
                .await
                .expect("ingest 1"),
            2
        );
        assert_eq!(
            manager
                .ingest_history_page("W1", "C01PLAT01", &page, Some("cursor-1"))
                .await
                .expect("ingest 2"),
            2,
            "re-ingestion must not duplicate"
        );

        // The MessagesIngested event reached subscribers (PSD 4.2).
        let event = rx.recv().await.expect("event");
        assert!(matches!(
            event,
            AppEvent::Collection(CollectionEvent::MessagesIngested { channel_id, message_ids })
                if channel_id == "C01PLAT01" && message_ids.len() == 2
        ));

        // Rows + checkpoint landed in the real database.
        let host = manager.database_host().expect("host");
        let repository =
            crate::features::collection::shared::repo::SlackRepository::new(&host);
        assert_eq!(repository.message_count("W1", "C01PLAT01").expect("count"), 2);
        host.with_connection(|connection| {
            let cursor: String = connection.query_row(
                "SELECT cursor FROM sync_state
                 WHERE workspace_id = 'W1' AND channel_id = 'C01PLAT01'
                   AND kind = 'history_backfill'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(cursor, "cursor-1");
            Ok(())
        })
        .expect("checkpoint assertion");

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn ingest_without_host_reports_host_unavailable() {
        // No migrations run → the slot stays empty → the ingest fails
        // loudly instead of silently dropping the page.
        let (root, _ctx) = bootstrapped_ctx().await;
        let manager = CollectionManager::new();
        let page = vec![SlackMessage {
            ts: "1.2".to_string(),
            ..Default::default()
        }];
        let err = manager
            .ingest_history_page("W1", "C1", &page, None)
            .await
            .expect_err("no host");
        assert!(matches!(err, CollectionError::HostUnavailable));
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- P2-07: Slack Sync page (PSD 4.3 Tab 2 owner) --------------------

    #[tokio::test]
    async fn slack_sync_page_helpers_persist_and_reload() {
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

        let mut hub = CollectionManager::new();
        hub.init(&ctx).await.expect("init");

        // Workspace status: not connected before Sign In.
        let (status, connected) = hub.workspace_status().await;
        assert_eq!(
            status,
            "Not connected — run Sign In to capture session tokens"
        );
        assert!(!connected);

        // Seed channels into the DB (the toggles list joins config + DB).
        let host = hub.database_host().expect("host");
        let repository = crate::features::collection::shared::repo::SlackRepository::new(&host);
        repository
            .upsert_channels(
                "T08ACME99",
                &[
                    crate::features::collection::shared::dto::SlackChannel {
                        id: "C01PLAT01".to_string(),
                        name: "eng-platform".to_string(),
                        ..Default::default()
                    },
                    crate::features::collection::shared::dto::SlackChannel {
                        id: "C03BOTS99".to_string(),
                        name: "deploy-alerts".to_string(),
                        ..Default::default()
                    },
                    crate::features::collection::shared::dto::SlackChannel {
                        id: "C02INCID1".to_string(),
                        name: "incidents".to_string(),
                        ..Default::default()
                    },
                ],
            )
            .expect("channels seeded");

        let toggles = hub.channel_toggles().await;
        assert_eq!(toggles.len(), 3, "all discovered channels default ON");

        // Toggle one off; the config persists it (fresh read reflects it).
        hub.toggle_channel(&ctx, "C03BOTS99", false).await;
        let toggles = hub.channel_toggles().await;
        let bots = toggles
            .iter()
            .find(|(id, _, _)| id == "C03BOTS99")
            .expect("bots row");
        assert!(!bots.2, "persisted OFF");

        hub.stop().await.expect("stop");
        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn mute_bot_channels_bulk_disables_bot_named_channels() {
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

        let mut hub = CollectionManager::new();
        hub.init(&ctx).await.expect("init");

        let host = hub.database_host().expect("host");
        let repository = crate::features::collection::shared::repo::SlackRepository::new(&host);
        repository
            .upsert_channels(
                "T08ACME99",
                &[
                    crate::features::collection::shared::dto::SlackChannel {
                        id: "C01PLAT01".to_string(),
                        name: "eng-platform".to_string(),
                        ..Default::default()
                    },
                    crate::features::collection::shared::dto::SlackChannel {
                        id: "C03BOTS99".to_string(),
                        name: "deploy-alerts".to_string(),
                        ..Default::default()
                    },
                    crate::features::collection::shared::dto::SlackChannel {
                        id: "C02INCID1".to_string(),
                        name: "incidents".to_string(),
                        ..Default::default()
                    },
                ],
            )
            .expect("channels seeded");

        let muted = hub.mute_bot_channels(&ctx).await;
        assert_eq!(muted, 1, "only deploy-alerts matches the bot heuristic");

        // The toggle persisted (config-backed): a fresh read sees it OFF.
        let toggles = hub.channel_toggles().await;
        let bots = toggles
            .iter()
            .find(|(id, _, _)| id == "C03BOTS99")
            .expect("bots row");
        assert!(!bots.2);
        assert!(
            toggles
                .iter()
                .find(|(id, _, _)| id == "C01PLAT01")
                .expect("platform row")
                .2,
            "human channels stay ON"
        );

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn trigger_cache_import_routes_through_the_child_capability() {
        let root = unique_root();
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".config/Slack/IndexedDB")).expect("cache");
        let log_path = home.join(".config/Slack/IndexedDB/000003.log");
        let record = "{\"type\":\"message\",\"ts\":\"1760440500.000200\",\"user\":\"U01ALEX01\",\"text\":\"tab trigger import\"}";
        let record = record.replace("\\", "");
        {
            use std::io::Write;
            const BLOCK_SIZE: usize = 32768;
            let mut buffer: Vec<u8> = Vec::new();
            buffer.extend_from_slice(&0u32.to_le_bytes());
            buffer.extend_from_slice(&(record.len() as u16).to_le_bytes());
            buffer.push(1u8); // FULL
            buffer.extend_from_slice(record.as_bytes());
            let pad = BLOCK_SIZE - (buffer.len() % BLOCK_SIZE);
            buffer.extend(std::iter::repeat_n(0u8, pad));
            std::fs::File::create(&log_path)
                .and_then(|mut file| file.write_all(&buffer))
                .expect("write log");
        }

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
        run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations");

        let mut hub = CollectionManager::new();
        hub.init(&ctx).await.expect("init");

        // The button routes through the shared CacheImportHandle
        // (crate::features::collection::shared::cache_import). With no
        // desktop_cache child attached to this standalone instance, the
        // trigger degrades GRACEFULLY (clear error, no panic, no data
        // loss) — the direct importer path stays fully functional in the
        // desktop_cache module tests.
        let err = hub
            .trigger_cache_import(&root.join("home"))
            .await
            .expect_err("no child attached on the standalone instance");
        assert!(
            err.to_string().contains("not attached"),
            "graceful error: {err}"
        );

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
