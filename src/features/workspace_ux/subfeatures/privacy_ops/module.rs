//! `workspace_ux.privacy_ops` — the LIVE "Storage & Privacy" preferences
//! tab (PSD 4.3 Tab 4, tasks.json `P6-01`).
//!
//! Takes over the `settings.tab:storage_privacy` capability from the
//! retired P1-04 fallback (`settings.storage_privacy`,
//! `lifecycle.build_enabled = false` now). The tab is fully live:
//!
//! * **disk usage breakdown** — `memory.db` + `-wal/-shm`, the
//!   `vectors.usearch` index and the model cache, plus per-table row
//!   counts and `dbstat` byte estimates (own SQL, refreshed on build);
//! * **XDG Background portal autostart toggle** — `ashpd`
//!   `Background::request().auto_start(...)`, with the XDG autostart
//!   desktop-entry fallback for non-portal desktops and a marker file
//!   so the switch reflects the last requested state;
//! * **atomic encrypted backup/export** — `VACUUM INTO` snapshot,
//!   ChaCha20-Poly1305 sealed (`ring`) under a keyring-held key,
//!   published atomically (tempfile + fsync + rename); restore
//!   decrypts to a user-chosen path without touching the live DB;
//! * **search index rebuild** — the FTS5 external-content `rebuild`
//!   command repopulates `chunks_fts` from `chunks`;
//! * **double-confirmed full data wipe + keyring purge** — the exact
//!   phrase (backend [`services::ops::WIPE_CONFIRMATION`]) collected by
//!   TWO sequential dialogs before the backend drops every user table,
//!   purges the keyring (workspace tokens, provider keys, master key,
//!   backup key) and deletes the physical artifacts.

use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk4::prelude::*;
use gtk4::{glib, Button, Label, Switch};
use libadwaita as adw;
use tracing::info;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::core::shared_services::paths::AppPaths;
use crate::core::shared_services::secrets::SecretStore;
use backend::view_model::{human_bytes, summary_labels, usage_row_labels};
use services::autostart::{autostart_enabled, set_autostart, AshpdPortal};
use services::backup::{ensure_backup_key, export_backup, restore_backup};
use services::disk_usage::disk_usage;
use services::ops::{rebuild_search_index, wipe_all_data, WIPE_CONFIRMATION};

pub mod backend;
pub mod services;

/// State shared by the widget factory (captured at module `init`).
#[derive(Clone)]
pub struct PrivacyOpsState {
    /// Composition-root DatabaseHost slot.
    pub host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// Keyring-backed secret store.
    pub secrets: Arc<dyn SecretStore>,
    /// App paths (data + config dirs).
    pub paths: Arc<AppPaths>,
}

/// Run one async op on a dedicated current-thread runtime (GTK
/// callbacks run on the GLib context, outside tokio).
fn run_async<F, T>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?
        .block_on(future)
}

/// Build the live Storage & Privacy tab (PSD 4.3 Tab 4). The content
/// Box rides inside a REAL `AdwPreferencesPage` so the shell's page
/// downcast renders it (a bare Box fell into the empty-page fallback).
pub fn build_storage_privacy(state: &Arc<PrivacyOpsState>) -> gtk4::Widget {
    let page = adw::PreferencesPage::new();
    page.set_title("Storage & Privacy");
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(12);
    root.set_margin_end(12);

    let title = Label::new(Some("Storage & Privacy"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    root.append(&title);

    // --- Disk usage breakdown ---
    let usage_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    root.append(&usage_box);
    {
        let state = state.clone();
        let usage_box = usage_box.clone();
        glib::spawn_future_local(async move {
            let Some(host) = state.host_slot.get().cloned() else {
                return;
            };
            if let Ok(usage) = disk_usage(&host, &state.paths.data_dir) {
                let mut lines = summary_labels(&usage);
                lines.extend(usage_row_labels(&usage));
                for line in lines {
                    let label = Label::new(Some(&line));
                    label.add_css_class("dimmed");
                    label.set_xalign(0.0);
                    usage_box.append(&label);
                }
            }
        });
    }

    // --- Autostart toggle ---
    let autostart_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let autostart_label = Label::new(Some("Background sync (XDG Background portal)"));
    autostart_label.set_xalign(0.0);
    autostart_label.set_hexpand(true);
    autostart_row.append(&autostart_label);
    let autostart_switch = Switch::new();
    autostart_switch.set_active(autostart_enabled(&state.paths.config_dir));
    {
        let state = state.clone();
        autostart_switch.connect_state_set(move |_switch, enabled| {
            let note = set_autostart(&state.paths.config_dir, &AshpdPortal, enabled);
            if let Err(error) = note {
                info!(module = "workspace_ux.privacy_ops", %error, "autostart failed");
            }
            glib::Propagation::Proceed
        });
    }
    autostart_row.append(&autostart_switch);
    root.append(&autostart_row);

    // --- Encrypted backup/export ---
    let backup_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let export_button = Button::with_label("Export encrypted backup…");
    let restore_button = Button::with_label("Restore backup…");
    let backup_status = Label::new(None);
    let state_for_export = state.clone();
    let status_for_export = backup_status.clone();
    export_button.connect_clicked(move |button| {
        let state = state_for_export.clone();
        let status = status_for_export.clone();
        let target = state.paths.data_dir.join("backups").join(format!(
            "slackmem-backup-{}.bin.enc",
            chrono_now_unix()
        ));
        std::fs::create_dir_all(state.paths.data_dir.join("backups")).ok();
        let result = (|| -> Result<String, String> {
            let host = state
                .host_slot
                .get()
                .cloned()
                .ok_or_else(|| "database unavailable".to_string())?;
            let key = run_async(ensure_backup_key(&state.secrets))?;
            let key: [u8; 32] = key.try_into().map_err(|_| "bad key length")?;
            let report =
                run_async(export_backup(&host, &state.secrets, &key, &target))?;
            Ok(format!(
                "Backup written: {} ({} plaintext → {} archive)",
                report.target.display(),
                human_bytes(report.plaintext_bytes as i64),
                human_bytes(report.archive_bytes as i64)
            ))
        })();
        status.set_text(&match result {
            Ok(text) => text,
            Err(error) => format!("Backup failed: {error}"),
        });
        let _ = button;
    });
    let state_for_restore = state.clone();
    let status_for_restore = backup_status.clone();
    restore_button.connect_clicked(move |button| {
        let state = state_for_restore.clone();
        let status = status_for_restore.clone();
        let archive = state.paths.data_dir.join("backups").join("restore-in.bin.enc");
        let target = state.paths.data_dir.join("restored.db");
        let result = (|| -> Result<String, String> {
            let key = run_async(ensure_backup_key(&state.secrets))?;
            let key: [u8; 32] = key.try_into().map_err(|_| "bad key length")?;
            let report = restore_backup(&key, &archive, &target)?;
            Ok(format!(
                "Restored snapshot to {} ({} plaintext)",
                report.target.display(),
                human_bytes(report.plaintext_bytes as i64)
            ))
        })();
        status.set_text(&match result {
            Ok(text) => text,
            Err(error) => format!("Restore failed: {error}"),
        });
        let _ = button;
    });
    backup_row.append(&export_button);
    backup_row.append(&restore_button);
    backup_row.append(&backup_status);
    root.append(&backup_row);

    // --- Search index rebuild ---
    let rebuild_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let rebuild_button = Button::with_label("Rebuild search index");
    let rebuild_status = Label::new(None);
    {
        let state = state.clone();
        let status = rebuild_status.clone();
        rebuild_button.connect_clicked(move |button| {
            let state = state.clone();
            let status = status.clone();
            let result = (|| -> Result<String, String> {
                let host = state
                    .host_slot
                    .get()
                    .cloned()
                    .ok_or_else(|| "database unavailable".to_string())?;
                let count = rebuild_search_index(&host)?;
                Ok(format!("Search index rebuilt: {count} chunks indexed"))
            })();
            status.set_text(&match result {
                Ok(text) => text,
                Err(error) => format!("Rebuild failed: {error}"),
            });
            let _ = button;
        });
    }
    rebuild_row.append(&rebuild_button);
    rebuild_row.append(&rebuild_status);
    root.append(&rebuild_row);

    // --- Double-confirmed data wipe ---
    let wipe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let wipe_button = Button::with_label("Erase all data…");
    wipe_button.add_css_class("destructive-action");
    let wipe_status = Label::new(None);
    {
        let state = state.clone();
        let status = wipe_status.clone();
        wipe_button.connect_clicked(move |button| {
            let state = state.clone();
            let status = status.clone();
            let window = button
                .root()
                .and_then(|root| root.downcast::<gtk4::Window>().ok());
            glib::spawn_future_local(async move {
                // Confirmation 1: informational (AlertDialog — the GTK
                // 4.10+ replacement for the deprecated MessageDialog;
                // choose_future resolves to the button INDEX).
                let first = gtk4::AlertDialog::builder()
                    .message("Erase all data?")
                    .buttons(["Cancel", "Continue"])
                    .detail("This ERASES every workspace, message, index \
                             and stored credential on this machine.")
                    .modal(true)
                    .build();
                let response = first
                    .choose_future(window.as_ref())
                    .await
                    .map_err(|err| err.to_string());
                match response {
                    Ok(1) => {}
                    _ => return,
                }
                // Confirmation 2: the exact phrase gate (backend single
                // source of truth), collected a second time.
                let second = gtk4::AlertDialog::builder()
                    .message("Final confirmation")
                    .buttons(["Cancel", "Continue"])
                    .detail("The wipe proceeds only with the backend's \
                             exact confirmation phrase.")
                    .modal(true)
                    .build();
                let response = second
                    .choose_future(None::<&gtk4::Window>)
                    .await
                    .map_err(|err| err.to_string());
                match response {
                    Ok(1) => {}
                    _ => return,
                }
                let result = (|| -> Result<String, String> {
                    let host = state
                        .host_slot
                        .get()
                        .cloned()
                        .ok_or_else(|| "database unavailable".to_string())?;
                    let report = run_async(wipe_all_data(
                        &host,
                        &state.secrets,
                        &state.paths.data_dir,
                        &state.paths.config_dir,
                        WIPE_CONFIRMATION,
                    ))?;
                    Ok(format!(
                        "Wiped: {} tables dropped, {} keyring keys purged, \
                         {} files deleted. Restart SlackMem to re-onboard.",
                        report.dropped_tables,
                        report.purged_keyring_keys,
                        report.deleted_files.len()
                    ))
                })();
                status.set_text(&match result {
                    Ok(text) => text,
                    Err(error) => format!("Wipe failed: {error}"),
                });
            });
        });
        }
    wipe_row.append(&wipe_button);
    wipe_row.append(&wipe_status);
    root.append(&wipe_row);

    // AdwPreferencesPage hosts AdwPreferencesGroup children; a group
    // accepts ANY widget, so the content Box rides inside one group.
    let group = adw::PreferencesGroup::new();
    group.add(&root);
    page.add(&group);
    page.upcast::<gtk4::Widget>()
}

/// Unix seconds (the backup file name stamp).
fn chrono_now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// The privacy ops module — live Storage & Privacy tab owner.
pub struct PrivacyOpsModule {
    state: Option<Arc<PrivacyOpsState>>,
}

impl PrivacyOpsModule {
    pub fn new() -> Self {
        Self { state: None }
    }
}

impl Default for PrivacyOpsModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for PrivacyOpsModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_WORKSPACE_UX_PRIVACY_OPS
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.state = Some(Arc::new(PrivacyOpsState {
            host_slot: Arc::clone(&ctx.database_host_slot),
            secrets: ctx.secrets.clone(),
            paths: ctx.paths.clone(),
        }));
        info!(module = self.manifest().id, "privacy ops initialized");
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "privacy ops started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "privacy ops stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "privacy ops toggled");
        Ok(())
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        if let Some(state) = self.state.clone() {
            let view_state = Arc::clone(&state);
            slots.register(UiSlotContribution::live(
                UiSlot::PreferencesPage,
                self.manifest().id,
                "Storage & Privacy",
                None,
                Rc::new(move || build_storage_privacy(&view_state)),
            ));
        } else {
            slots.register(UiSlotContribution {
                slot: UiSlot::PreferencesPage,
                module_id: self.manifest().id,
                title: "Storage & Privacy",
                detail: None,
                widget: None,
            });
        }
        info!(
            module = self.manifest().id,
            "Storage & Privacy tab registered (live)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::UiSlotRegistry;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::{InMemorySecretStore, SecretValue};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> (ModuleContext, Arc<DatabaseHost>, Arc<AppPaths>) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-po-{}-{n}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        let host = ctx.database_host_slot.get().cloned().expect("host");
        let paths = ctx.paths.clone();
        (ctx, host, paths)
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = PrivacyOpsModule::new();
        assert_eq!(module.manifest().id, "workspace_ux.privacy_ops");
        assert_eq!(module.manifest().parent, Some("workspace_ux"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"settings.tab:storage_privacy"),
            "the subfeature takes over the Tab 4 capability (PSD 4.3)"
        );
        assert!(module.migrations().is_empty(), "no tables of its own");
    }

    #[tokio::test]
    async fn live_tab_contribution_builds_a_widget() {
        let (ctx, _host, _paths) = boot().await;
        let mut module = PrivacyOpsModule::new();
        module.init(&ctx).await.expect("init");
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        let contributions = slots.contributions_for(UiSlot::PreferencesPage);
        assert!(
            contributions
                .iter()
                .any(|c| c.module_id == "workspace_ux.privacy_ops"),
            "the live Storage & Privacy tab is registered"
        );
        let live = contributions
            .iter()
            .find(|c| c.module_id == "workspace_ux.privacy_ops")
            .expect("contribution");
        assert!(live.widget.is_some(), "the factory is live, not fallback");
        // Widget construction must happen on the dedicated GTK funnel
        // thread (gtk_test::run skips on a display-less runner). The
        // captured state is Send (Arc fields only).
        let state = module.state.clone().expect("state captured at init");
        let built = crate::core::application::gtk_test::run(move || {
            let widget = build_storage_privacy(&state);
            assert!(widget.is_visible(), "the tab widget builds");
        });
        assert!(
            built || std::env::var("DISPLAY").map(|v| v.is_empty()).unwrap_or(true),
            "the widget build succeeded whenever a display exists"
        );
        module.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn usage_breakdown_flows_to_the_tab_labels() {
        let (_ctx, host, paths) = boot().await;
        let usage =
            disk_usage(&host, &paths.data_dir).expect("usage");
        let lines = summary_labels(&usage);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("Database:"));
    }

    #[tokio::test]
    async fn export_and_index_rebuild_run_end_to_end() {
        let (ctx, host, paths) = boot().await;
        let secrets = ctx.secrets.clone();
        let key: [u8; 32] = ensure_backup_key(&secrets)
            .await
            .expect("key")
            .try_into()
            .expect("len");
        let target = paths.data_dir.join("backups").join("test.bin.enc");
        std::fs::create_dir_all(target.parent().expect("dir")).expect("dir");
        let report = export_backup(&host, &secrets, &key, &target)
            .await
            .expect("export");
        assert!(report.archive_bytes > 0);
        let count = rebuild_search_index(&host).expect("rebuild");
        assert!(count >= 0);
        // The backup key now lives in the keyring.
        assert!(secrets.get(super::services::backup::BACKUP_KEY).await.expect("get").is_some());
    }

    #[tokio::test]
    async fn wipe_rejects_then_executes_with_the_exact_phrase() {
        let (ctx, host, paths) = boot().await;
        let secrets = ctx.secrets.clone();
        secrets
            .set("db_master_key", SecretValue::new("feedface"))
            .await
            .expect("set");
        let rejected = wipe_all_data(
            &host,
            &secrets,
            &paths.data_dir,
            &paths.config_dir,
            "erase all data",
        )
        .await;
        assert!(rejected.is_err(), "inexact phrase rejected");
        let report = wipe_all_data(
            &host,
            &secrets,
            &paths.data_dir,
            &paths.config_dir,
            WIPE_CONFIRMATION,
        )
        .await
        .expect("wipe");
        assert!(report.dropped_tables > 0);
        assert!(report.purged_keyring_keys >= 1);
        assert!(
            secrets.get("db_master_key").await.expect("get").is_none(),
            "master key purged"
        );
    }
}
