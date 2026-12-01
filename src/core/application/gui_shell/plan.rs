//! Pure slot-plan computation for the GUI shell (PSD 4.3).
//!
//! [`ShellPlan::build`] reduces the startup [`UiSlotRegistry`] ledger into
//! per-slot mounting lists. The reduction is plain data-in/data-out so unit
//! tests (and the recursive removal matrix) can validate slot composition
//! without a running GTK backend; the Relm4 shell only consumes the finished
//! plan and invokes the contribution factories on the GTK main thread.

use crate::core::application::ui_slots::{
    SlotWidgetFactory, UiSlot, UiSlotContribution, UiSlotRegistry,
};

/// One slot entry prepared for shell assembly.
#[derive(Clone)]
pub struct SlotPlan {
    /// Contributing module ID — used as the host child name (`GtkStack`
    /// page name, preferences page key).
    pub module_id: &'static str,
    /// Display title (nav label, preferences tab title, ...).
    pub title: String,
    /// Targeting key (`UiSlotContribution::detail`).
    pub detail: Option<String>,
    /// Live widget factory; `None` for bookkeeping-only contributions.
    pub widget: Option<SlotWidgetFactory>,
}

impl From<&UiSlotContribution> for SlotPlan {
    fn from(contribution: &UiSlotContribution) -> Self {
        Self {
            module_id: contribution.module_id,
            title: contribution.title.to_owned(),
            detail: contribution.detail.map(str::to_owned),
            widget: contribution.widget.clone(),
        }
    }
}

/// The shell's complete mounting plan for one application run.
///
/// Order inside every list follows ledger registration order, which the
/// registry derives from the topological module walk (parents before
/// subfeatures — PSD 4.3).
#[derive(Clone, Default)]
pub struct ShellPlan {
    /// `nav.primary` pages for the content `GtkStack`.
    pub nav: Vec<SlotPlan>,
    /// `sidebar.status` pills for the bottom status card.
    pub status_pills: Vec<SlotPlan>,
    /// `drawer.inspector` pages for the Thread Inspector drawer.
    pub drawer: Vec<SlotPlan>,
    /// `preferences.page` tabs for the `AdwPreferencesDialog`.
    pub preference_pages: Vec<SlotPlan>,
    /// `preferences.section` groups, keyed by their parent page.
    pub preference_sections: Vec<SlotPlan>,
    /// `modal.onboarding` startup modal trigger.
    pub onboarding: Option<SlotPlan>,
}

impl ShellPlan {
    /// Reduce the startup ledger into per-slot mounting lists.
    pub fn build(ledger: &UiSlotRegistry) -> Self {
        let mut plan = Self::default();
        for contribution in ledger.contributions() {
            match contribution.slot {
                UiSlot::NavPrimary => plan.nav.push(SlotPlan::from(contribution)),
                UiSlot::SidebarStatus => plan.status_pills.push(SlotPlan::from(contribution)),
                UiSlot::DrawerInspector => plan.drawer.push(SlotPlan::from(contribution)),
                UiSlot::PreferencesPage => plan.preference_pages.push(SlotPlan::from(contribution)),
                UiSlot::PreferencesSection => {
                    plan.preference_sections.push(SlotPlan::from(contribution));
                }
                UiSlot::ModalOnboarding => plan.onboarding = Some(SlotPlan::from(contribution)),
            }
        }
        plan
    }

    /// Sections whose `detail` matches `page_key` — the preference groups
    /// belonging to one `preferences.page` entry (key = that page
    /// contribution's `module_id`).
    pub fn sections_for(&self, page_key: &str) -> Vec<&SlotPlan> {
        self.preference_sections
            .iter()
            .filter(|section| section.detail.as_deref() == Some(page_key))
            .collect()
    }

    /// Sections that target no known page (or none at all). The shell hosts
    /// them on a generic "Extensions" preferences page so no contribution is
    /// ever silently dropped.
    pub fn orphan_sections(&self) -> Vec<&SlotPlan> {
        let known_pages: Vec<&str> = self.preference_pages.iter().map(|p| p.module_id).collect();
        self.preference_sections
            .iter()
            .filter(|section| {
                section
                    .detail
                    .as_deref()
                    .is_none_or(|key| !known_pages.contains(&key))
            })
            .collect()
    }

    /// Whether the header preferences entry point should be exposed.
    pub fn has_preferences(&self) -> bool {
        !self.preference_pages.is_empty() || !self.preference_sections.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::glib::object::Cast as _;
    use std::rc::Rc;

    /// Bookkeeping-only ledger exercising every PSD 4.3 slot.
    fn sample_ledger() -> UiSlotRegistry {
        let mut ledger = UiSlotRegistry::new();
        ledger.register(UiSlotContribution::bookkeeping(
            UiSlot::NavPrimary,
            "assistant",
            "Ask",
        ));
        ledger.register(UiSlotContribution::bookkeeping(
            UiSlot::NavPrimary,
            "search.search_explorer",
            "Search",
        ));
        ledger.register(UiSlotContribution::bookkeeping(
            UiSlot::SidebarStatus,
            "collection.realtime_sync",
            "Sync",
        ));
        ledger.register(UiSlotContribution::bookkeeping(
            UiSlot::DrawerInspector,
            "search.search_explorer",
            "Thread Inspector",
        ));
        ledger.register(UiSlotContribution::bookkeeping(
            UiSlot::PreferencesPage,
            "llm_providers",
            "AI Server",
        ));
        ledger.register(UiSlotContribution {
            slot: UiSlot::PreferencesSection,
            module_id: "llm_providers.ollama",
            title: "Ollama",
            detail: Some("llm_providers"),
            widget: None,
        });
        ledger.register(UiSlotContribution {
            slot: UiSlot::PreferencesSection,
            module_id: "workspace_ux.onboarding",
            title: "Onboarding",
            detail: None,
            widget: None,
        });
        ledger.register(UiSlotContribution::bookkeeping(
            UiSlot::ModalOnboarding,
            "workspace_ux.onboarding",
            "Welcome",
        ));
        ledger
    }

    #[test]
    fn build_routes_every_psd_slot() {
        let plan = ShellPlan::build(&sample_ledger());

        assert_eq!(
            plan.nav.iter().map(|p| p.module_id).collect::<Vec<_>>(),
            vec!["assistant", "search.search_explorer"],
            "nav order must follow ledger (topological) order"
        );
        assert_eq!(plan.status_pills.len(), 1);
        assert_eq!(plan.status_pills[0].title, "Sync");
        assert_eq!(plan.drawer.len(), 1);
        assert_eq!(plan.preference_pages.len(), 1);
        assert_eq!(plan.preference_sections.len(), 2);
        assert!(
            plan.onboarding.is_some(),
            "onboarding trigger must be captured"
        );
    }

    #[test]
    fn empty_ledger_yields_empty_plan() {
        let plan = ShellPlan::build(&UiSlotRegistry::new());
        assert!(plan.nav.is_empty());
        assert!(plan.status_pills.is_empty());
        assert!(plan.drawer.is_empty());
        assert!(plan.preference_pages.is_empty());
        assert!(plan.preference_sections.is_empty());
        assert!(plan.onboarding.is_none());
        assert!(!plan.has_preferences());
    }

    #[test]
    fn sections_route_to_pages_and_orphans_fall_back() {
        let plan = ShellPlan::build(&sample_ledger());

        let owned = plan.sections_for("llm_providers");
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].module_id, "llm_providers.ollama");

        let orphans = plan.orphan_sections();
        assert_eq!(
            orphans.len(),
            1,
            "detail-less section must land on the Extensions page"
        );
        assert_eq!(orphans[0].module_id, "workspace_ux.onboarding");

        // A section pointing at an unknown page is also an orphan.
        let mut ledger = sample_ledger();
        ledger.register(UiSlotContribution {
            slot: UiSlot::PreferencesSection,
            module_id: "collection.cdp_auth",
            title: "CDP Auth",
            detail: Some("missing_page"),
            widget: None,
        });
        let plan = ShellPlan::build(&ledger);
        assert_eq!(
            plan.orphan_sections().len(),
            2,
            "unknown-page reference must not be dropped silently"
        );
    }

    #[test]
    fn live_factories_survive_the_plan() {
        let mut ledger = UiSlotRegistry::new();
        ledger.register(UiSlotContribution::live(
            UiSlot::NavPrimary,
            "assistant",
            "Ask",
            None,
            Rc::new(|| gtk4::Label::new(None).upcast::<gtk4::Widget>()),
        ));
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.nav.len(), 1);
        assert!(plan.nav[0].widget.is_some());
        assert_eq!(plan.nav[0].title, "Ask");
    }
}
