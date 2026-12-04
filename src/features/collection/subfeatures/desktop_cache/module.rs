//! `collection.desktop_cache` — read-only local Slack cache importer
//! subfeature (PSD 6.1 subfeature 1, tasks.json `P2-03`).
//!
//! Probes the three Slack Desktop install layouts, copies the
//! LevelDB/IndexedDB folders to `/tmp/slackmem-cache-<pid>` (lock-contention
//! isolation), decodes Snappy-compressed LevelDB records into normalized
//! messages, ingests them idempotently through the shared repository
//! (P2-02) with a `MessagesIngested` event per channel page, and deletes
//! the temporary copy. Contributes the **"Import Local Slack Cache"** row
//! to the Slack Sync preferences tab (PSD 4.3 `preferences.slack_sync.section`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use adw::prelude::*;
use libadwaita as adw;
use tracing::info;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution};
use crate::core::communication::{AppEvent, CollectionEvent};
use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::collection::shared::dto::{ChannelsPage, HistoryPage, SlackMessage, UsersPage};

pub mod services;

use self::services::TempCache;

/// Offline import summary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportSummary {
    /// Decoded message records (across every discovered workspace file).
    pub messages: usize,
}

/// The local cache importer subfeature module.
#[derive(Clone)]

pub struct DesktopCacheModule {
    /// Composition-root DatabaseHost slot (P2-01 pipeline fills it).
    database_host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// Typed event bus for ingest publication (PSD 4.2).
    events: crate::core::communication::EventBus,
    /// Home directory for the cache probe (derived from bootstrapped
    /// paths at `init`; P1-9 wires the preference-row button to it).
    home: std::path::PathBuf,
}

impl DesktopCacheModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            events: crate::core::communication::EventBus::default(),
            home: std::env::temp_dir(),
        }
    }

    fn database_host(&self) -> Result<Arc<DatabaseHost>, ModuleError> {
        self.database_host_slot
            .get()
            .cloned()
            .ok_or_else(|| ModuleError::Init("database host unavailable".into()))
    }

    /// Run the offline import against the user's home directory: probe →
    /// temp-copy → decode → idempotent ingest → cleanup. Messages are
    /// attributed to the synthetic `desktop_cache` workspace/channel page
    /// they carry (the cache rows carry their own channel ids when
    /// present; unknown ones land under `imported`).
    /// First/last ts of the batch for the sync-checkpoint span.
    fn message_span(messages: &[SlackMessage]) -> Option<(String, String)> {
        let first = messages.first().map(|m| m.ts.clone())?;
        let last = messages.last().map(|m| m.ts.clone())?;
        Some((first, last))
    }

    pub async fn import(&self, home: &Path) -> Result<ImportSummary, ModuleError> {
        let host = self.database_host()?;
        let sources = services::probe_cache_roots(home);
        if sources.is_empty() {
            info!(
                module = self.manifest().id,
                "no Slack Desktop cache directories found"
            );
            return Ok(ImportSummary::default());
        }

        // PSD 6.1: copy to /tmp/slackmem-cache-<pid> to avoid lock
        // contention with a running Slack client; deleted on drop.
        let temp = TempCache {
            root: services::copy_to_temp(&sources, std::process::id())
                .map_err(|err| ModuleError::Init(err.to_string()))?
                .0,
        };
        // Read each copied log exactly once; decode from memory (PSD 6.1:
        // the copy exists precisely so the live store's state can't shift
        // underneath us).
        let logs: Vec<Vec<u8>> = services::collect_log_files(&[PathBuf::from(&temp.root)])
            .iter()
            .filter_map(|path| std::fs::read(path).ok())
            .collect();
        let messages: Vec<SlackMessage> = services::harvest_messages_from_logs(&logs);

        // Group by channel: the cache records carry their channel in the
        // surrounding context; the canonical importer treats each decoded
        // page under the synthetic `desktop-cache` channel bucket keyed by
        // (workspace, channel) from the record when present.
        // P1-3 fix: attribute imported messages to the user's real
        // workspace. The literal "desktop_cache"/"imported" scope stranded
        // every import outside all workspace-scoped consumers (extraction
        // evidence, scoped search, timelines).
        // P1-9d bootstrapped a fallback workspace when none exists — but on
        // a fresh install the backfill creates the real workspace seconds
        // after boot, and a too-early bootstrap strands the import (and
        // every workspace-scoped consumer's LIMIT-1 pick) in a second
        // workspace. P1-9e: wait (bounded) for the real workspace first —
        // the offline import still works on a never-signed-in install by
        // falling back to WLOCAL01 after the wait.
        let mut resolved: Option<String> = None;
        for _ in 0..45 {
            let found = host
                .with_connection(|connection| {
                    connection.query_row(
                        "SELECT id FROM workspaces ORDER BY rowid LIMIT 1",
                        [],
                        |row| row.get::<_, String>(0),
                    )
                })
                .ok();
            if let Some(id) = found {
                resolved = Some(id);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        }
        let workspace_id = match resolved {
            Some(id) => id,
            None => host
                .with_connection(|connection| {
                    connection.execute(
                        "INSERT INTO workspaces (id, name) VALUES ('WLOCAL01', 'Local Import')",
                        [],
                    )?;
                    Ok("WLOCAL01".to_string())
                })
                .map_err(|err| ModuleError::Init(err.to_string()))?,
        };

        // Group by the record's channel (fallback: a single "imported"
        // channel) and make sure the channel rows exist before the message
        // upserts reference them.
        let span = Self::message_span(&messages);
        let message_count = messages.len();
        let mut batches: std::collections::BTreeMap<String, Vec<SlackMessage>> =
            std::collections::BTreeMap::new();
        for message in messages {
            let channel = message
                .channel
                .clone()
                .unwrap_or_else(|| "imported".to_string());
            batches.entry(channel).or_default().push(message);
        }

        let repository = crate::features::collection::shared::repo::SlackRepository::new(&host);
        let mut touched = Vec::new();
        for (channel_id, batch) in &batches {
            host.with_connection(|connection| {
                connection.execute(
                    "INSERT OR IGNORE INTO channels (workspace_id, id, name)
                     VALUES (?1, ?2, ?2)",
                    rusqlite::params![workspace_id, channel_id],
                )
            })
            .map_err(|err| ModuleError::Init(err.to_string()))?;
            touched.extend(
                repository
                    .upsert_messages(&workspace_id, channel_id, batch)
                    .map_err(|err| ModuleError::Init(err.to_string()))?,
            );
        }
        let primary_channel = batches
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| "imported".into());
        if let Some((first, last)) = span {
            repository
                .save_sync_checkpoint(
                    &workspace_id,
                    &primary_channel,
                    "cache_import",
                    Some(first.as_str()),
                    Some(last.as_str()),
                    None,
                )
                .map_err(|err| ModuleError::Init(err.to_string()))?;
        }

        if message_count > 0 {
            self.events.publish(AppEvent::from(CollectionEvent::MessagesIngested {
                channel_id: primary_channel,
                message_ids: touched,
            }));
        }

        temp.cleanup();
        info!(
            module = self.manifest().id,
            imported = message_count,
            "local Slack cache import complete"
        );
        Ok(ImportSummary {
            messages: message_count,
        })
    }

    /// Page-level decode helpers exposed for tests and future subfeatures.
    pub fn parse_history_page(json: &str) -> Option<HistoryPage> {
        serde_json::from_str(json).ok()
    }

    pub fn parse_users_page(json: &str) -> Option<UsersPage> {
        serde_json::from_str(json).ok()
    }

    pub fn parse_channels_page(json: &str) -> Option<ChannelsPage> {
        serde_json::from_str(json).ok()
    }
}

impl Default for DesktopCacheModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for DesktopCacheModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_COLLECTION_DESKTOP_CACHE
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        self.events = ctx.events.clone();
        self.home = std::env::var("HOME")
            .map(std::path::PathBuf::from)
            .ok()
            .filter(|home| home.is_dir())
            .or_else(|| {
                ctx.paths
                    .data_dir
                    .ancestors()
                    .nth(3)
                    .map(std::path::Path::to_path_buf)
            })
            .unwrap_or_else(std::env::temp_dir);
        info!(
            module = self.manifest().id,
            "Desktop cache importer initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Desktop cache importer started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Desktop cache importer stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Desktop cache importer toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        // A REAL handle around the import pipeline (the manager's
        // "Import Local Slack Cache" button drives it). The instance
        // clones the shared host slot + event bus — both Arc'd.
        let module = Self {
            database_host_slot: Arc::clone(&self.database_host_slot),
            events: self.events.clone(),
            home: self.home.clone(),
        };
        Some(Arc::new(
            crate::features::collection::shared::cache_import::CacheImportHandle {
                run: Arc::new(move |home: &Path| {
                    let module = module.clone();
                    let home = home.to_path_buf();
                    Box::pin(async move {
                        module
                            .import(&home)
                            .await
                            .map(|summary| {
                                crate::features::collection::shared::cache_import::ImportSummary {
                                    messages: summary.messages,
                                }
                            })
                            .map_err(|err| err.to_string())
                    })
                        as futures::future::BoxFuture<
                            'static,
                            Result<
                                crate::features::collection::shared::cache_import::ImportSummary,
                                String,
                            >,
                        >
                }),
            },
        ) as Arc<dyn DomainCapability>)
    }

    fn register_ui(&self, slots: &mut crate::core::application::ui_slots::UiSlotRegistry) {
        // PSD 4.3: the "Import Local Slack Cache" row inside the Sync
        // preferences tab (read-only description at P2-03; the button
        // wiring lands with the sync subfeatures).
        // P1-9: the row carries a REAL Import button driving the module's
        // CacheImportHandle. The P2-03 read-only stub made the whole flow
        // inert (the manager's page has a wired button, but the ATSPI
        // click could land on this stub row, so the import never ran and
        // "Imported 0 message(s)" passed the old smoke check silently).
        let handle = self
            .domain_capability()
            .and_then(|capability| {
                let any: Arc<dyn std::any::Any + Send + Sync> = capability;
                any.downcast::<crate::features::collection::shared::cache_import::CacheImportHandle>()
                    .ok()
                    .map(|typed| (*typed).clone())
            })
            .expect("desktop_cache must provide its own cache_import handle");
        let home = self.home.clone();
        slots.register(UiSlotContribution::live(
            UiSlot::PreferencesSection,
            self.manifest().id,
            "Import Local Slack Cache",
            Some("settings.slack_sync"),
            std::rc::Rc::new(move || {
                let row = adw::ActionRow::builder()
                    .title("Import Local Slack Cache")
                    .subtitle(
                        "Reads the Slack Desktop app's offline LevelDB cache \
                         (native, Flatpak and Snap installs) into the local \
                         database — no network required.",
                    )
                    .build();
                let button = gtk4::Button::with_label("Import");
                let subtitle = row.clone();
                let handle = handle.clone();
                let home = home.clone();
                button.connect_clicked(move |_| {
                    let handle = handle.clone();
                    let home = home.clone();
                    let subtitle = subtitle.clone();
                    gtk4::glib::spawn_future_local(async move {
                        match (handle.run)(&home).await {
                            Ok(summary) => subtitle.set_subtitle(&format!(
                                "Imported {} message(s) from the local cache.",
                                summary.messages
                            )),
                            Err(err) => subtitle
                                .set_subtitle(&format!("Import failed: {err}")),
                        }
                    });
                });
                row.add_suffix(&button);
                let badge = gtk4::Label::new(Some("offline"));
                badge.add_css_class("dim-label");
                row.add_suffix(&badge);
                row.upcast::<gtk4::Widget>()
            }),
        ));
        info!(module = self.manifest().id, "Import Local Slack Cache row registered");
    }
}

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
            "slackmem-desktop-cache-module-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = DesktopCacheModule::new();
        assert_eq!(module.manifest().id, "collection.desktop_cache");
        assert_eq!(module.manifest().parent, Some("collection"));
        assert_eq!(module.manifest().entry_struct, "DesktopCacheModule");
        assert!(
            module
                .manifest()
                .provides
                .contains(&"collection.cache_import"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(
            module.manifest().ui_slots.contains(&"preferences.slack_sync.section"),
            "the Import Local Slack Cache row is declared in feature.toml"
        );
    }

    #[tokio::test]
    async fn import_ingests_a_synthetic_cache_end_to_end() {
        let root = unique_root();
        let home = root.join("home");
        // Build a synthetic native cache: one .log with two compressed
        // records (the services tests prove the decode; this proves the
        // wiring into the real database through the composition root).
        let cache_dir = home.join(".config/Slack/IndexedDB");
        std::fs::create_dir_all(&cache_dir).expect("cache dir");
        let log_path = cache_dir.join("000003.log");
        let records = [
            "{\"type\":\"message\",\"ts\":\"1760440500.000200\",\"user\":\"U01ALEX01\",\"text\":\"offline import one\"}".to_string(),
            "{\"type\":\"message\",\"ts\":\"1760440600.000300\",\"user\":\"U03DEVON3\",\"text\":\"offline import two\"}".to_string(),
        ];
        {
            use std::io::Write;
            const BLOCK_SIZE: usize = 32768;
            let mut buffer: Vec<u8> = Vec::new();
            for record in &records {
                buffer.extend_from_slice(&0u32.to_le_bytes());
                buffer.extend_from_slice(&(record.len() as u16).to_le_bytes());
                buffer.push(1u8); // FULL
                buffer.extend_from_slice(record.as_bytes());
            }
            let pad = BLOCK_SIZE - (buffer.len() % BLOCK_SIZE);
            buffer.extend(std::iter::repeat_n(0u8, pad));
            std::fs::File::create(&log_path)
                .and_then(|mut file| file.write_all(&buffer))
                .expect("write log");
        }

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
        registry.start_all(&ctx).await.expect("modules start");
        run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations fill the host slot");

        // The importer runs against the REAL home that carries the cache.
        let mut module = DesktopCacheModule::new();
        module.init(&ctx).await.expect("init");

        // P1-3: the import refuses to run without a workspace to attribute
        // messages to, so seed one first (mirrors a signed-in user).
        {
            let seed_host = module.database_host().expect("host");
            crate::features::collection::shared::repo::SlackRepository::new(&seed_host)
                .upsert_workspace("T08ACME99", "Acme Inc", None)
                .expect("seed workspace");
        }

        let summary = module.import(&root.join("home")).await.expect("import");
        assert_eq!(summary.messages, 2, "both records ingested");

        // Rows are durable in the real encrypted database.
        let host = module.database_host().expect("host");
        let repository =
            crate::features::collection::shared::repo::SlackRepository::new(&host);
        assert_eq!(
            repository.message_count("T08ACME99", "imported").expect("count"),
            2
        );
        assert!(
            repository
                .message_text("T08ACME99", "imported", "1760440500.000200")
                .expect("read")
                .expect("present")
                .contains("offline import one")
        );

        // The temp copy is gone after import.
        assert!(
            !std::env::temp_dir()
                .join(format!("slackmem-cache-{}", std::process::id()))
                .exists(),
            "PSD 6.1: the temporary copy must be deleted"
        );

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn import_without_cache_is_a_clean_noop() {
        let root = unique_root();
        let env = MockEnv::new(&[(
            "HOME",
            root.join("empty-home").to_str().expect("utf8"),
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

        let mut module = DesktopCacheModule::new();
        module.init(&ctx).await.expect("init");
        let summary = module.import(&root.join("empty-home")).await.expect("noop");
        assert_eq!(summary.messages, 0, "nothing found, nothing imported");
        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
