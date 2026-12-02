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

use gtk4::prelude::*;
use gtk4::Label;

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
}

impl IntelligenceTabModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: None,
        }
    }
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

/// The live tab page: extraction status + scheduling posture.
fn build_intelligence_tab(
    host_slot: &Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    root.set_margin_top(24);
    root.set_margin_bottom(24);
    root.set_margin_start(24);
    root.set_margin_end(24);

    let title = Label::new(Some("Intelligence"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    root.append(&title);

    // Extraction status: per-kind open/total counts (own SQL).
    let extraction_title = Label::new(Some("Knowledge extraction"));
    extraction_title.add_css_class("heading");
    extraction_title.set_xalign(0.0);
    root.append(&extraction_title);
    let summary = Label::new(Some(&match host_slot.get().cloned() {
        Some(host) => {
            // Own SQL (PSD 8.2): the knowledge store belongs to the
            // intelligence feature — this tab reads only through its own
            // query.
            let counts = read_knowledge_counts(&host).unwrap_or_default();
            if counts.is_empty() {
                "No knowledge items yet — the extraction worker fills the \
                 store from settled threads."
                    .to_string()
            } else {
                counts
                    .iter()
                    .map(|(kind, status, count)| {
                        format!("{kind}/{status}: {count}")
                    })
                    .collect::<Vec<_>>()
                    .join("  ·  ")
            }
        }
        None => "No database attached yet.".to_string(),
    }));
    summary.set_wrap(true);
    summary.set_xalign(0.0);
    root.append(&summary);

    // Scheduling posture (the P5-01 gate rules; the D-Bus probes run at
    // scan time — the tab states the policy, not a live reading).
    let posture_title = Label::new(Some("Scheduling posture"));
    posture_title.add_css_class("heading");
    posture_title.set_xalign(0.0);
    root.append(&posture_title);
    for (heading, body) in [
        (
            "Power",
            "Background scans pause while the machine is discharging \
             (org.freedesktop.UPower). Without a battery service the gate \
             degrades safely.",
        ),
        (
            "Idle",
            "Background scans wait for ≥15 minutes of user inactivity \
             (org.freedesktop.ScreenSaver). Unknown idle state blocks \
             conservatively.",
        ),
        (
            "Concurrency",
            "Exactly one background job at a time; interactive Q&A \
             preempts immediately.",
        ),
        (
            "Extraction rules",
            "Threads settle after ≥2h idle with ≥2 humans and ≥40 words \
             (or explicit markers). Items are kept only above the 0.75 \
             confidence floor with strict message provenance; rephrased \
             statements supersede older ones (cosine > 0.80).",
        ),
    ] {
        let heading = Label::new(Some(heading));
        heading.add_css_class("dimmed");
        heading.set_xalign(0.0);
        root.append(&heading);
        let body_label = Label::new(Some(body));
        body_label.set_wrap(true);
        body_label.set_xalign(0.0);
        root.append(&body_label);
    }

    root.upcast::<gtk4::Widget>()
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
            slots.register(UiSlotContribution::live(
                crate::core::application::ui_slots::UiSlot::PreferencesPage,
                self.manifest().id,
                "Intelligence",
                None,
                std::rc::Rc::new(move || build_intelligence_tab(&host_slot)),
            ));
        } else {
            // Fallback path (init never ran): static descriptor.
            slots.register(fallback_tab_contribution(self.manifest().id, &TAB));
        }
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Some(Arc::clone(&ctx.database_host_slot));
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
