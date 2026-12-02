//! `settings.intelligence` — the Intelligence preferences tab (PSD 4.3,
//! tasks.json `P5-03`).
//!
//! Contributes the "Intelligence" tab to the shell's `preferences.page`
//! slot (PSD 4.3). With P5-01/P5-02 landed this is now a LIVE tab:
//! extraction status (per-kind knowledge-item counts from the
//! bitemporal store, own SQL through the core DatabaseHost — no
//! cross-feature imports) and the scheduling posture of the power/idle
//! gate. When `init` never ran (removal probes, bookkeeping
//! construction) it degrades to the static fallback descriptor.

use std::sync::Arc;

use adw::prelude::*;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use tokio::sync::RwLock;

use crate::core::shared_services::config::SlackMemConfig;

use crate::core::application::ui_slots::{UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::settings::shared::{fallback_tab_contribution, TabDescriptor};

/// Static descriptor for the fallback path (init never ran).
pub static TAB: TabDescriptor = TabDescriptor {
    title: "Intelligence",
    pending_rows: &[
        (
            "Extraction status",
            "Initialize the shell to inspect the knowledge store.",
        ),
    ],
};

/// The Intelligence tab module (provides `settings.tab:intelligence`).
pub struct IntelligenceTabModule {
    /// Composition-root DatabaseHost slot (captured at `init`; the live
    /// widget reads the knowledge store through it).
    database_host_slot: Option<Arc<std::sync::OnceLock<Arc<DatabaseHost>>>>,
    /// Modular config store: the tab OWNS `[modules."settings.intelligence"]`
    /// and persists its switches there (PSD 5.2).
    config: Option<Arc<RwLock<SlackMemConfig>>>,
    /// `config.toml` location for persistence; `None` in tests.
    config_path: Option<std::path::PathBuf>,
}

impl IntelligenceTabModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: None,
            config: None,
            config_path: None,
        }
    }

}

/// Persist one knob into `[modules."settings.intelligence"]` (PSD 5.2)
/// and save `config.toml` when a path is known.
async fn persist_knob(
    config: &Arc<RwLock<SlackMemConfig>>,
    config_path: Option<&std::path::PathBuf>,
    key: &str,
    value: toml::Value,
) {
    let snapshot = {
        let mut config = config.write().await;
        let module = config
            .modules
            .entry("settings.intelligence".to_string())
            .or_default();
        module.values.insert(key.to_string(), value);
        config.clone()
    };
    if let Some(path) = config_path {
        if let Err(err) = snapshot.save(path) {
            tracing::warn!(error = %err, "failed to save config.toml");
        }
    }
}

/// Read one boolean knob (absent = the documented default).
fn knob_bool(config: &RwLock<SlackMemConfig>, key: &str, default: bool) -> bool {
    config
        .blocking_read()
        .modules
        .get("settings.intelligence")
        .and_then(|module| module.values.get(key))
        .and_then(|value| value.as_bool())
        .unwrap_or(default)
}

/// Read one integer knob (absent = the documented default).
fn knob_int(config: &RwLock<SlackMemConfig>, key: &str, default: i64) -> i64 {
    config
        .blocking_read()
        .modules
        .get("settings.intelligence")
        .and_then(|module| module.values.get(key))
        .and_then(|value| value.as_integer())
        .unwrap_or(default)
}

impl Default for IntelligenceTabModule {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-kind/status knowledge-item counts, read through this module's
/// OWN SQL (the knowledge store belongs to the intelligence feature; a
/// read-only query string crosses no code boundary).
fn read_knowledge_counts(
    host: &Arc<DatabaseHost>,
) -> Result<Vec<(String, String, i64)>, String> {
    host.with_connection(|connection| {
        let mut statement = connection.prepare(
            "SELECT kind, status, COUNT(*) FROM knowledge_items GROUP BY kind, status",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .map_err(|err| err.to_string())
}

/// The live tab page: extraction toggles, scheduling knobs, and the
/// gate posture notes. A REAL `AdwPreferencesPage` so the shell's
/// downcast renders it (the P5-03 Box variant never displayed).
fn build_intelligence_tab(
    host_slot: &Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    config: Arc<RwLock<SlackMemConfig>>,
    config_path: Option<std::path::PathBuf>,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    page.set_title("Intelligence");

    // -- Knowledge extraction ------------------------------------------
    let extraction = adw::PreferencesGroup::new();
    extraction.set_title("Knowledge extraction");
    let status = adw::ActionRow::builder()
        .title("Extraction status")
        .subtitle(match host_slot.get().cloned() {
            Some(host) => {
                let counts = read_knowledge_counts(&host).unwrap_or_default();
                if counts.is_empty() {
                    "No knowledge items yet — the extraction worker fills \
                     the store from settled threads."
                        .to_string()
                } else {
                    counts
                        .iter()
                        .map(|(kind, status, count)| format!("{kind}/{status}: {count}"))
                        .collect::<Vec<_>>()
                        .join("  ·  ")
                }
            }
            None => "No database attached yet.".to_string(),
        })
        .build();
    extraction.add(&status);
    let kind_rows: [(&str, &str, &str); 4] = [
        ("extract_decisions", "Decisions", "Extract decision statements"),
        ("extract_action_items", "Action Items", "Extract assignable action items"),
        ("extract_risks", "Risks", "Extract risk statements"),
        ("extract_open_questions", "Open Questions", "Extract open questions"),
    ];
    for (key, title, subtitle) in kind_rows {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .active(knob_bool(&config, key, true))
            .build();
        {
            let config = Arc::clone(&config);
            let config_path = config_path.clone();
            let key = key.to_string();
            row.connect_active_notify(move |switch| {
                let config = Arc::clone(&config);
                let config_path = config_path.clone();
                let key = key.clone();
                let active = switch.is_active();
                glib::spawn_future_local(async move {
                    persist_knob(&config, config_path.as_ref(), &key, toml::Value::Boolean(active))
                        .await;
                });
            });
        }
        extraction.add(&row);
    }
    let chatter = adw::SwitchRow::builder()
        .title("Casual-chatter filter")
        .subtitle("Skip threads without decisions, markers, substance, or two humans")
        .active(knob_bool(&config, "casual_chatter_filter", true))
        .build();
    {
        let config = Arc::clone(&config);
        let config_path = config_path.clone();
        chatter.connect_active_notify(move |switch| {
            let config = Arc::clone(&config);
            let config_path = config_path.clone();
            let active = switch.is_active();
            glib::spawn_future_local(async move {
                persist_knob(
                    &config,
                    config_path.as_ref(),
                    "casual_chatter_filter",
                    toml::Value::Boolean(active),
                )
                .await;
            });
        });
    }
    extraction.add(&chatter);
    page.add(&extraction);

    // -- Scheduling ------------------------------------------------------
    let scheduling = adw::PreferencesGroup::new();
    scheduling.set_title("Scheduling");
    let battery_row = adw::SwitchRow::builder()
        .title("Scan on battery")
        .subtitle("Allow background extraction while discharging")
        .active(knob_bool(&config, "scan_on_battery", false))
        .build();
    {
        let config = Arc::clone(&config);
        let config_path = config_path.clone();
        battery_row.connect_active_notify(move |switch| {
            let config = Arc::clone(&config);
            let config_path = config_path.clone();
            let active = switch.is_active();
            glib::spawn_future_local(async move {
                persist_knob(
                    &config,
                    config_path.as_ref(),
                    "scan_on_battery",
                    toml::Value::Boolean(active),
                )
                .await;
            });
        });
    }
    scheduling.add(&battery_row);
    let idle_row = adw::SwitchRow::builder()
        .title("Idle gate")
        .subtitle("Wait for ≥15 minutes of user inactivity before scans")
        .active(knob_bool(&config, "idle_gate", true))
        .build();
    {
        let config = Arc::clone(&config);
        let config_path = config_path.clone();
        idle_row.connect_active_notify(move |switch| {
            let config = Arc::clone(&config);
            let config_path = config_path.clone();
            let active = switch.is_active();
            glib::spawn_future_local(async move {
                persist_knob(
                    &config,
                    config_path.as_ref(),
                    "idle_gate",
                    toml::Value::Boolean(active),
                )
                .await;
            });
        });
    }
    scheduling.add(&idle_row);
    let wait = adw::SpinRow::builder()
        .title("Wait after reply (s)")
        .subtitle("Minimum seconds after the last reply before a thread may be scanned")
        .adjustment(&gtk4::Adjustment::new(
            knob_int(&config, "wait_after_reply_secs", 30) as f64,
            0.0,
            3600.0,
            15.0,
            60.0,
            0.0,
        ))
        .build();
    {
        let config = Arc::clone(&config);
        let config_path = config_path.clone();
        wait.connect_changed(move |spin| {
            let config = Arc::clone(&config);
            let config_path = config_path.clone();
            let value = spin.value() as i64;
            glib::spawn_future_local(async move {
                persist_knob(
                    &config,
                    config_path.as_ref(),
                    "wait_after_reply_secs",
                    toml::Value::Integer(value),
                )
                .await;
            });
        });
    }
    scheduling.add(&wait);
    page.add(&scheduling);

    // -- Posture notes (the P5-01 gate rules) ----------------------------
    let posture = adw::PreferencesGroup::new();
    posture.set_title("Scheduling posture");
    for (title, subtitle) in [
        (
            "Power",
            "Background scans pause while discharging (org.freedesktop.UPower); \
             without a battery service the gate degrades safely.",
        ),
        (
            "Idle",
            "Background scans wait for ≥15 minutes of user inactivity \
             (org.freedesktop.ScreenSaver). Unknown idle state blocks conservatively.",
        ),
        (
            "Concurrency",
            "Exactly one background job at a time; interactive Q&A preempts immediately.",
        ),
        (
            "Extraction rules",
            "Threads settle after ≥2h idle with ≥2 humans and ≥40 words (or explicit \
             markers). Items are kept only above the 0.75 confidence floor with strict \
             message provenance; rephrased statements supersede older ones (cosine > 0.80).",
        ),
    ] {
        let row = adw::ActionRow::builder().title(title).subtitle(subtitle).build();
        row.add_prefix(&{
            let dot = gtk4::Label::new(Some("·"));
            dot.add_css_class("dimmed");
            dot
        });
        posture.add(&row);
    }
    page.add(&posture);
    page
}

#[async_trait::async_trait]
impl FeatureModule for IntelligenceTabModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_SETTINGS_INTELLIGENCE
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        if let Some(host_slot) = self.database_host_slot.clone() {
            let config = self
                .config
                .clone()
                .expect("config captured at init before register_ui");
            let config_path = self.config_path.clone();
            slots.register(UiSlotContribution::live(
                crate::core::application::ui_slots::UiSlot::PreferencesPage,
                self.manifest().id,
                "Intelligence",
                None,
                std::rc::Rc::new(move || {
                    build_intelligence_tab(&host_slot, Arc::clone(&config), config_path.clone())
                        .upcast::<gtk4::Widget>()
                }),
            ));
        } else {
            // Fallback path (init never ran): static descriptor.
            slots.register(fallback_tab_contribution(self.manifest().id, &TAB));
        }
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Some(Arc::clone(&ctx.database_host_slot));
        self.config = Some(Arc::clone(&ctx.config));
        self.config_path = ctx.config_path.clone();
        tracing::info!(module = self.manifest().id, "Intelligence tab initialized (live)");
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
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        tracing::info!(module = self.manifest().id, %enabled, "Intelligence tab toggled");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::UiSlot;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn registers_preferences_page_slot() {
        let module = IntelligenceTabModule::new();
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        let pages = slots.contributions_for(UiSlot::PreferencesPage);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].title, "Intelligence");
        assert_eq!(pages[0].module_id, "settings.intelligence");
        assert!(pages[0].widget.is_some());
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = IntelligenceTabModule::new();
        assert_eq!(module.manifest().id, "settings.intelligence");
        assert_eq!(module.manifest().parent, Some("settings"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"settings.tab:intelligence"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.manifest().entry_struct, "IntelligenceTabModule");
    }

    #[tokio::test]
    async fn live_tab_reads_the_knowledge_store() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-intel-tab-{}-{n}",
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

        let mut module = IntelligenceTabModule::new();
        module.init(&ctx).await.expect("init");
        let mut slots = UiSlotRegistry::new();
        module.register_ui(&mut slots);
        let pages = slots.contributions_for(UiSlot::PreferencesPage);
        assert_eq!(pages.len(), 1);
        assert!(pages[0].widget.is_some(), "live factory after init");

        // The live widget factory is exercised by the GUI smoke under
        // Xvfb (GTK cannot initialize in headless unit tests); here we
        // assert the factory exists and the store read path works.
        let host_slot = ctx.database_host_slot.clone();
        let counts = read_knowledge_counts(&host_slot.get().cloned().expect("host"))
            .expect("counts");
        assert!(counts.is_empty(), "fresh store");

        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }
}
