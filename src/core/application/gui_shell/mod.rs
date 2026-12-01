//! Relm4/GTK4/Libadwaita GUI shell (PSD 4.3, tasks.json `P1-03`).
//!
//! The shell owns the root `AdwApplicationWindow` and its fixed host
//! containers, but never hardcodes pages, preference tabs or status pills:
//! everything is mounted from the slot ledger that enabled feature modules
//! contribute through `FeatureModule::register_ui`:
//!
//! | Slot | Host container (PSD 4.3) |
//! | --- | --- |
//! | `nav.primary` | `AdwNavigationSplitView` sidebar + `GtkStack` |
//! | `sidebar.status` | Bottom status card in the left sidebar |
//! | `drawer.inspector` | `AdwOverlaySplitView` Thread Inspector drawer |
//! | `preferences.page` / `preferences.section` | `AdwPreferencesDialog` |
//! | `modal.onboarding` | Startup modal trigger |
//!
//! Composition happens in two layers, both unit-testable without a display:
//! [`plan`] reduces the ledger into pure mounting lists, and [`app`]
//! assembles the widget tree on the GTK main thread (plus full widget-tree
//! smoke tests that run under `GDK_BACKEND=broadway`).

mod app;
mod plan;

pub use app::run_shell;
pub use plan::ShellPlan;
