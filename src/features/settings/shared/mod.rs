//! Parent-child interface shared across the `settings` feature tree
//! (PSD 4.1 "Parent-Child Capability Interfaces").
//!
//! The four fallback tab subfeatures (`settings.ai_server`, `slack_sync`,
//! `intelligence`, `storage_privacy`) differ only in their descriptor, so
//! the widget construction and slot-contribution plumbing live here once.
//!
//! Ownership note (PSD 4.3): the *real* preferences tabs belong to their
//! domain features (`llm_providers` → Tab 1, `collection` → Tab 2,
//! `intelligence` → Tab 3, `workspace_ux.storage_privacy` → Tab 4). These
//! placeholder tabs keep the settings dialog functional until each owner
//! lands; the owner task retires its counterpart by flipping
//! `lifecycle.build_enabled = false` in the subfeature's `feature.toml`
//! (a one-line manifest change, no code edit).

use std::rc::Rc;

use adw::prelude::*;
use libadwaita as adw;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution};

/// Static description of one fallback preferences tab.
pub struct TabDescriptor {
    /// Tab (and page) title as shown in the `AdwPreferencesDialog`.
    pub title: &'static str,
    /// `(row title, row subtitle)` pairs describing the live rows that the
    /// owning feature will contribute once it ships.
    pub pending_rows: &'static [(&'static str, &'static str)],
}

/// Build the `preferences.page` slot contribution for a fallback tab
/// subfeature. The factory runs on demand (each dialog open builds a fresh,
/// stateless page) and returns an `AdwPreferencesPage` per the PSD 4.3
/// widget contract.
pub fn fallback_tab_contribution(
    module_id: &'static str,
    descriptor: &'static TabDescriptor,
) -> UiSlotContribution {
    UiSlotContribution::live(
        UiSlot::PreferencesPage,
        module_id,
        descriptor.title,
        None,
        Rc::new(move || build_page(descriptor)),
    )
}

/// Assemble the placeholder `AdwPreferencesGroup` for one descriptor
/// (one `AdwActionRow` per pending entry).
pub fn build_group(descriptor: &TabDescriptor) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(descriptor.title);
    group.set_description(Some(
        "Placeholder served by the settings hub until the owning feature \
         module registers its live rows.",
    ));

    for &(title, subtitle) in descriptor.pending_rows {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        group.add(&row);
    }
    group
}

/// Assemble the placeholder `AdwPreferencesPage` for one descriptor.
pub fn build_page(descriptor: &TabDescriptor) -> gtk4::Widget {
    let page = adw::PreferencesPage::new();
    page.set_title(descriptor.title);
    page.add(&build_group(descriptor));
    page.upcast::<gtk4::Widget>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::glib::object::Cast as _;

    static SAMPLE: TabDescriptor = TabDescriptor {
        title: "AI Server",
        pending_rows: &[("Preset", "pending")],
    };

    #[test]
    fn contribution_targets_the_preferences_page_slot() {
        let contribution = fallback_tab_contribution("settings.sample", &SAMPLE);
        assert_eq!(contribution.slot, UiSlot::PreferencesPage);
        assert_eq!(contribution.module_id, "settings.sample");
        assert_eq!(contribution.title, "AI Server");
        assert!(contribution.detail.is_none());
        assert!(contribution.widget.is_some());
    }

    #[test]
    fn page_builds_with_a_row_per_pending_entry() {
        crate::core::application::gtk_test::run(|| {
            let page = build_page(&SAMPLE)
                .downcast::<adw::PreferencesPage>()
                .expect("fallback tab must build an AdwPreferencesPage");
            assert_eq!(page.title().as_str(), "AI Server");

            let group = build_group(&SAMPLE);
            assert_eq!(group.title().as_str(), "AI Server");
            let rows = group.observe_children();
            assert_eq!(rows.n_items(), 1, "one row per pending entry");
        });
    }
}
