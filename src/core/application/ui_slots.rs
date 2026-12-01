//! Dynamic UI slot registry (PSD 4.3).
//!
//! The root window shell never hardcodes pages or preference tabs: enabled
//! modules contribute typed entries into these slots at startup. P1-03
//! upgrades the registered values into live Relm4 components; P1-02 ships
//! the typed contribution bookkeeping so the removal matrix can already be
//! enforced statically.

/// The fixed host containers exposed by the shell (PSD 4.3 slot table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiSlot {
    /// `nav.primary` — left `AdwNavigationSplitView` sidebar + `GtkStack`.
    NavPrimary,
    /// `sidebar.status` — bottom status card in the left sidebar.
    SidebarStatus,
    /// `drawer.inspector` — right `AdwOverlaySplitView` slide-over pane.
    DrawerInspector,
    /// `preferences.page` — `AdwPreferencesDialog` top-level tabs.
    PreferencesPage,
    /// `preferences.<tab>.section` — rows inside a parent's tab.
    PreferencesSection,
    /// `modal.onboarding` — startup modal trigger.
    ModalOnboarding,
}

impl UiSlot {
    /// Canonical slot identifier string (PSD 4.3 table).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NavPrimary => "nav.primary",
            Self::SidebarStatus => "sidebar.status",
            Self::DrawerInspector => "drawer.inspector",
            Self::PreferencesPage => "preferences.page",
            Self::PreferencesSection => "preferences.section",
            Self::ModalOnboarding => "modal.onboarding",
        }
    }
}

/// One module's claim on a shell slot at startup (P1-02 bookkeeping form;
/// the GUI shell swaps these for live components in P1-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiSlotContribution {
    /// Host container being claimed.
    pub slot: UiSlot,
    /// Contributing module ID (from its `feature.toml`).
    pub module_id: &'static str,
    /// Display title (nav label, preferences tab title, ...).
    pub title: &'static str,
}

/// Startup-time slot ledger populated by `register_ui` calls.
#[derive(Debug, Default, Clone)]
pub struct UiSlotRegistry {
    contributions: Vec<UiSlotContribution>,
}

impl UiSlotRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a module contribution. Later registrations for the same
    /// (slot, module) pair replace earlier ones — module replacement keeps
    /// the ledger clean (PSD replacement boundary).
    pub fn register(&mut self, contribution: UiSlotContribution) {
        self.contributions.retain(|existing| {
            existing.slot != contribution.slot || existing.module_id != contribution.module_id
        });
        self.contributions.push(contribution);
    }

    /// All recorded contributions in registration order.
    pub fn contributions(&self) -> &[UiSlotContribution] {
        &self.contributions
    }

    /// Contributions targeting one slot, in registration order.
    pub fn contributions_for(&self, slot: UiSlot) -> Vec<UiSlotContribution> {
        self.contributions
            .iter()
            .copied()
            .filter(|c| c.slot == slot)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_strings_match_psd_table() {
        assert_eq!(UiSlot::NavPrimary.as_str(), "nav.primary");
        assert_eq!(UiSlot::SidebarStatus.as_str(), "sidebar.status");
        assert_eq!(UiSlot::DrawerInspector.as_str(), "drawer.inspector");
        assert_eq!(UiSlot::PreferencesPage.as_str(), "preferences.page");
        assert_eq!(UiSlot::PreferencesSection.as_str(), "preferences.section");
        assert_eq!(UiSlot::ModalOnboarding.as_str(), "modal.onboarding");
    }

    #[test]
    fn replacement_replaces_same_slot_and_module_only() {
        let mut slots = UiSlotRegistry::new();
        slots.register(UiSlotContribution {
            slot: UiSlot::NavPrimary,
            module_id: "assistant",
            title: "Ask",
        });
        slots.register(UiSlotContribution {
            slot: UiSlot::NavPrimary,
            module_id: "assistant",
            title: "Ask v2",
        });
        slots.register(UiSlotContribution {
            slot: UiSlot::NavPrimary,
            module_id: "search.search_explorer",
            title: "Search",
        });

        let nav = slots.contributions_for(UiSlot::NavPrimary);
        assert_eq!(
            nav.len(),
            2,
            "same-module re-registration must replace, not duplicate"
        );
        assert_eq!(nav[0].title, "Ask v2");
        assert_eq!(nav[1].module_id, "search.search_explorer");
    }
}
