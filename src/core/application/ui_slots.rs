//! Dynamic UI slot registry (PSD 4.3).
//!
//! The root window shell never hardcodes pages or preference tabs: enabled
//! modules contribute typed entries into these slots at startup via
//! `FeatureModule::register_ui`. Contributions may be bookkeeping-only
//! (`widget: None`) or carry a live [`SlotWidgetFactory`] that the Relm4
//! GUI shell (`core/application/gui_shell`, `P1-03`) invokes on the GTK
//! main thread to mount the module's views into the fixed host containers.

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

/// Factory invoked by the GUI shell on the GTK main thread to materialize a
/// module's live widget for a slot (PSD 4.3, `P1-03`).
///
/// Per-slot widget contract — the returned widget must be (or downcast to):
///
/// | Slot | Required widget type | Placed into |
/// | --- | --- | --- |
/// | `nav.primary` | `gtk4::Widget` | `GtkStack` page (title = `title`) |
/// | `sidebar.status` | `gtk4::Widget` | Status card pill row |
/// | `drawer.inspector` | `gtk4::Widget` | Inspector drawer `GtkStack` page |
/// | `preferences.page` | `libadwaita::PreferencesPage` | `AdwPreferencesDialog` tab |
/// | `preferences.section` | `libadwaita::PreferencesGroup` | Group under the `detail`-named page |
/// | `modal.onboarding` | `libadwaita::Dialog` or `gtk4::Window` | Presented at startup |
///
/// Factories are plain `Fn` builders so the ledger stays cloneable and the
/// shell can rebuild stateless views on demand (e.g. re-open preferences).
/// Stateful Relm4 components live inside the contributing module: it keeps
/// its `relm4::Controller` (interior-mutable behind `&self`) and the factory
/// only hands out `controller.widget()` clones.
pub type SlotWidgetFactory = std::rc::Rc<dyn Fn() -> gtk4::Widget + 'static>;

/// One module's claim on a shell slot at startup.
///
/// `widget: None` marks pure bookkeeping entries (modules without a GUI,
/// removal probes, unit tests); `widget: Some(factory)` makes the GUI shell
/// build the module's live Relm4/GTK output when materializing the slot.
#[derive(Clone)]
pub struct UiSlotContribution {
    /// Host container being claimed.
    pub slot: UiSlot,
    /// Contributing module ID (from its `feature.toml`).
    pub module_id: &'static str,
    /// Display title (nav label, preferences tab title, ...).
    pub title: &'static str,
    /// Optional targeting key: e.g. `preferences.section` names the
    /// `preferences.page` key that owns the group. `None` elsewhere.
    pub detail: Option<&'static str>,
    /// Live widget factory; `None` for bookkeeping-only contributions.
    pub widget: Option<SlotWidgetFactory>,
}

impl UiSlotContribution {
    /// Bookkeeping-only contribution (no live widget).
    pub const fn bookkeeping(slot: UiSlot, module_id: &'static str, title: &'static str) -> Self {
        Self {
            slot,
            module_id,
            title,
            detail: None,
            widget: None,
        }
    }

    /// Live contribution carrying a widget factory for the given slot.
    pub fn live(
        slot: UiSlot,
        module_id: &'static str,
        title: &'static str,
        detail: Option<&'static str>,
        widget: SlotWidgetFactory,
    ) -> Self {
        Self {
            slot,
            module_id,
            title,
            detail,
            widget: Some(widget),
        }
    }
}

// Manual `Debug`: widget factories are opaque closures, so only their
// presence is reported (never invoked or leaked through logging).
impl std::fmt::Debug for UiSlotContribution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiSlotContribution")
            .field("slot", &self.slot)
            .field("module_id", &self.module_id)
            .field("title", &self.title)
            .field("detail", &self.detail)
            .field("widget", &self.widget.is_some())
            .finish()
    }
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
            .filter(|c| c.slot == slot)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::glib::object::Cast as _;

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
        slots.register(UiSlotContribution::bookkeeping(
            UiSlot::NavPrimary,
            "assistant",
            "Ask",
        ));
        slots.register(UiSlotContribution::bookkeeping(
            UiSlot::NavPrimary,
            "assistant",
            "Ask v2",
        ));
        slots.register(UiSlotContribution::bookkeeping(
            UiSlot::NavPrimary,
            "search.search_explorer",
            "Search",
        ));

        let nav = slots.contributions_for(UiSlot::NavPrimary);
        assert_eq!(
            nav.len(),
            2,
            "same-module re-registration must replace, not duplicate"
        );
        assert_eq!(nav[0].title, "Ask v2");
        assert_eq!(nav[1].module_id, "search.search_explorer");
    }

    #[test]
    fn live_contributions_clone_and_keep_factories() {
        let mut slots = UiSlotRegistry::new();
        let factory: SlotWidgetFactory =
            std::rc::Rc::new(|| gtk4::Label::new(Some("stub")).upcast::<gtk4::Widget>());
        slots.register(UiSlotContribution::live(
            UiSlot::SidebarStatus,
            "collection.realtime_sync",
            "Sync",
            None,
            std::rc::Rc::clone(&factory),
        ));

        let pills = slots.contributions_for(UiSlot::SidebarStatus);
        assert_eq!(pills.len(), 1);
        assert!(pills[0].widget.is_some(), "factory must survive the ledger");
        assert!(pills[0].detail.is_none());

        // The ledger stays cloneable (Rc factories) for shell plumbing.
        let cloned = slots.clone();
        assert_eq!(cloned.contributions_for(UiSlot::SidebarStatus).len(), 1);
    }

    #[test]
    fn section_detail_targets_its_preferences_page() {
        let mut slots = UiSlotRegistry::new();
        slots.register(UiSlotContribution {
            slot: UiSlot::PreferencesSection,
            module_id: "llm_providers.ollama",
            title: "Ollama",
            detail: Some("ai_server"),
            widget: None,
        });
        let sections = slots.contributions_for(UiSlot::PreferencesSection);
        assert_eq!(sections[0].detail, Some("ai_server"));
    }
}
