//! The Relm4 application shell (PSD 4.3, tasks.json `P1-03`).
//!
//! Owns the root `AdwApplicationWindow` and its three dynamic hosts:
//!
//! * `nav.primary` — left [`adw::NavigationSplitView`] sidebar
//!   ([`gtk4::StackSidebar`]) + content [`gtk4::Stack`];
//! * `drawer.inspector` — right [`adw::OverlaySplitView`] slide-over pane
//!   (Thread Inspector drawer, opened via `AppMsg::OpenThreadDrawer`, the
//!   shell endpoint of `UiCommand::OpenThreadDrawer` from PSD 4.2);
//! * `sidebar.status` — bottom status card with module-contributed pills
//!   (Sync / AI Server once those modules ship in P2).
//!
//! The structural widget tree is assembled imperatively instead of through
//! the `view!` macro on purpose: the typed split-view setters
//! (`set_sidebar(Option<&impl IsA<NavigationPage>>)`) and the dynamic,
//! data-driven slot population read as straightforward GTK calls, while the
//! macro still generates the root window and the component plumbing. Slot
//! composition itself lives in the pure [`super::plan::ShellPlan`].

use adw::prelude::*;
use gtk4::glib;
use libadwaita as adw;
use relm4::prelude::*;

use super::plan::{ShellPlan, SlotPlan};
use crate::core::application::ui_slots::SlotWidgetFactory;
use crate::core::communication::{CommandBus, UiCommand};

/// The application identifier (PSD 5.3 Secret Service namespace).
pub const APP_ID: &str = "io.slackmem.SlackMem";

/// Environment knob for automated desktop smoke tests (PSD 7): when set to
/// an integer number of seconds, the shell schedules an automatic quit so
/// `GDK_BACKEND=broadway` headless runs can verify the full widget tree.
const SMOKE_QUIT_ENV: &str = "SLACKMEM_GUI_SMOKE_SECS";

/// Initialization payload handed to the shell after core bootstrap.
pub struct ShellInit {
    /// Finished slot mounting plan (PSD 4.3).
    pub plan: ShellPlan,
    /// Shared UI-command bus (PSD 4.2): the shell is the endpoint of
    /// `UiCommand::OpenThreadDrawer` published by the Ask citation pills.
    pub commands: CommandBus,
}

/// Messages accepted by the shell component.
#[derive(Debug)]
pub enum AppMsg {
    /// Shell endpoint of `UiCommand::OpenThreadDrawer` (PSD 4.2): reveal the
    /// Thread Inspector drawer and optionally focus one module's page.
    OpenThreadDrawer {
        /// Drawer page to focus (contributing module ID); `None` keeps the
        /// currently selected page.
        module_id: Option<String>,
    },
    /// Quit the application (window close button or smoke auto-quit).
    Quit,
}

/// Strong handles to the host containers the update loop manipulates.
#[derive(Clone)]
struct ShellWidgets {
    /// Drawer host (`drawer.inspector` slot).
    drawer_split: adw::OverlaySplitView,
    /// Drawer page stack inside the inspector pane.
    drawer_stack: gtk4::Stack,
    /// Primary navigation stack (`nav.primary` slot).
    nav_stack: gtk4::Stack,
}

/// The root shell model.
pub struct AppModel {
    /// Root window handle (kept for programmatic shutdown).
    window: adw::ApplicationWindow,
    /// Host widget handles.
    widgets: ShellWidgets,
}

#[relm4::component(pub)]
impl SimpleComponent for AppModel {
    type Init = ShellInit;
    type Input = AppMsg;
    type Output = ();

    view! {
        adw::ApplicationWindow {
            set_title: Some("SlackMem"),
            set_default_size: (1120, 760),
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let plan = init.plan;

        // Startup modal trigger (PSD 4.3 `modal.onboarding`): presented
        // before the window becomes interactive.
        if let Some(entry) = &plan.onboarding
            && let Some(factory) = &entry.widget
        {
            present_onboarding(&root, entry, factory);
        }

        let widgets = assemble_shell(&plan);
        root.set_content(Some(&widgets.drawer_split));

        // Shell endpoint for the future `UiCommand::OpenThreadDrawer` bridge
        // (PSD 4.2): external modules activate this GAction to reveal the
        // Thread Inspector drawer, without importing GUI types.
        let open_drawer = gtk4::gio::SimpleAction::new("open-thread-drawer", None);
        {
            let sender = sender.clone();
            open_drawer.connect_activate(move |_, _| {
                sender.input(AppMsg::OpenThreadDrawer { module_id: None });
            });
        }
        root.add_action(&open_drawer);

        tracing::info!(
            nav_pages = widgets.nav_stack.pages().n_items(),
            drawer_pages = widgets.drawer_stack.pages().n_items(),
            "GUI shell assembled"
        );

        // Desktop smoke hook: auto-quit after N seconds under a headless GDK
        // backend (PSD 7 Linux Desktop Smoke Test harness).
        if let Some(seconds) = smoke_quit_seconds() {
            let sender = sender.clone();
            let _quit_source = glib::timeout_add_seconds_local(seconds, move || {
                sender.input(AppMsg::Quit);
                glib::ControlFlow::Break
            });
        }

        let model = Self {
            window: root.clone(),
            widgets,
        };
        let widgets = view_output!();
        // PSD 4.2 command bridge: the shell is the endpoint of
        // `UiCommand::OpenThreadDrawer` published by the Ask citation
        // pills. A plain thread blocking-recvs the broadcast and feeds
        // the component — the GAction lookup from pill buttons fails
        // with "Action does not exist" on this muxer wiring (v13
        // probe evidence), so the bus is the authoritative path.
        let command_rx = init.commands.subscribe();
        let bridge_sender = sender.clone();
        std::thread::spawn(move || {
            let mut command_rx = command_rx;
            loop {
                match command_rx.blocking_recv() {
                    Ok(UiCommand::OpenThreadDrawer { .. }) => {
                        bridge_sender.input(AppMsg::OpenThreadDrawer { module_id: None });
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                }
            }
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: AppMsg, _sender: ComponentSender<Self>) {
        match message {
            AppMsg::OpenThreadDrawer { module_id } => {
                eprintln!("[drawer-debug] shell msg received module_id={module_id:?}");
                if let Some(id) = module_id {
                    self.widgets.drawer_stack.set_visible_child_name(&id);
                }
                self.widgets.drawer_split.set_show_sidebar(true);
                eprintln!(
                    "[drawer-debug] sidebar_visible={:?}",
                    self.widgets.drawer_split.shows_sidebar()
                );
            }
            AppMsg::Quit => self.window.destroy(),
        }
    }
}

/// Seconds after which the smoke run auto-quits, from `SLACKMEM_GUI_SMOKE_SECS`.
fn smoke_quit_seconds() -> Option<u32> {
    std::env::var(SMOKE_QUIT_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
}

/// Assemble the full shell structure and mount all live slot widgets
/// (PSD 4.3 host table). Returns the host handles; the caller attaches
/// `drawer_split` as the window content, keeping this function free of any
/// concrete root window type (unit-testable without an `AdwApplication`).
fn assemble_shell(plan: &ShellPlan) -> ShellWidgets {
    // ---- Right pane: Thread Inspector drawer (`drawer.inspector`) ----
    let (drawer_split, drawer_stack) = build_drawer_pane(plan);
    // ---- Left + center: primary navigation split view (`nav.primary`) ----
    let (nav_split, nav_stack) = build_nav_pane(plan);
    drawer_split.set_content(Some(&nav_split));
    ShellWidgets {
        drawer_split,
        drawer_stack,
        nav_stack,
    }
}

/// The `drawer.inspector` host: `AdwOverlaySplitView` with its slide-over
/// Thread Inspector pane (PSD 4.3). Returns the split view and its page
/// stack so the update loop can focus pages when `UiCommand::OpenThreadDrawer`
/// arrives (PSD 4.2).
fn build_drawer_pane(plan: &ShellPlan) -> (adw::OverlaySplitView, gtk4::Stack) {
    let drawer_split = adw::OverlaySplitView::new();
    drawer_split.set_show_sidebar(false);
    drawer_split.set_min_sidebar_width(360.0);
    drawer_split.set_max_sidebar_width(600.0);

    let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new(
        "Thread Inspector",
        "Slide-over detail",
    )));
    let close = gtk4::Button::new();
    close.set_icon_name("window-close-symbolic");
    close.set_tooltip_text(Some("Close inspector"));
    {
        let drawer_split = drawer_split.clone();
        close.connect_clicked(move |_| drawer_split.set_show_sidebar(false));
    }
    header.pack_start(&close);

    let drawer_stack = gtk4::Stack::new();
    drawer_stack.set_vexpand(true);
    drawer_stack.set_hexpand(true);
    if plan.drawer.is_empty() {
        drawer_stack.add_titled(
            &empty_state_label("No module currently provides a Thread Inspector view."),
            Some("drawer-empty"),
            "Empty",
        );
    } else {
        for entry in &plan.drawer {
            if let Some(factory) = &entry.widget {
                let widget = factory();
                drawer_stack.add_titled(&widget, Some(entry.module_id), &entry.title);
            }
        }
    }

    pane.append(&header);
    pane.append(&drawer_stack);
    let page = adw::NavigationPage::new(&pane, "Thread Inspector");
    drawer_split.set_sidebar(Some(&page));
    (drawer_split, drawer_stack)
}

/// The `nav.primary` host: `AdwNavigationSplitView` with a sidebar pane
/// (dynamic nav list via `GtkStackSidebar` + bottom status card) and a
/// content pane hosting the module pages in a `GtkStack` (PSD 4.3).
fn build_nav_pane(plan: &ShellPlan) -> (adw::NavigationSplitView, gtk4::Stack) {
    let nav_split = adw::NavigationSplitView::new();

    let nav_stack = gtk4::Stack::new();
    nav_stack.set_hexpand(true);
    nav_stack.set_vexpand(true);
    nav_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    if plan.nav.is_empty() {
        nav_stack.add_titled(
            &empty_state_label(
                "No feature module has registered a navigation page yet.\n\
                 The Ask, Search and Knowledge Inbox views appear here once \
                 their modules ship.",
            ),
            Some("getting-started"),
            "Getting started",
        );
    } else {
        for entry in &plan.nav {
            if let Some(factory) = &entry.widget {
                let widget = factory();
                nav_stack.add_titled(&widget, Some(entry.module_id), &entry.title);
            }
        }
    }

    // Sidebar pane ("Library"): nav list + bottom status card.
    let sidebar_toolbar = adw::ToolbarView::new();
    let sidebar_header = adw::HeaderBar::new();
    sidebar_header.set_title_widget(Some(&adw::WindowTitle::new(
        "SlackMem",
        "Local-first Slack memory",
    )));

    let nav_sidebar = gtk4::StackSidebar::new();
    nav_sidebar.set_stack(&nav_stack);
    nav_sidebar.set_vexpand(true);

    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&nav_sidebar));
    sidebar_toolbar.add_bottom_bar(&build_status_card(plan));
    nav_split.set_sidebar(Some(&adw::NavigationPage::new(&sidebar_toolbar, "Library")));

    // Content pane: page header (with preferences entry point) + nav stack.
    let content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let content_header = adw::HeaderBar::new();
    content_header.set_title_widget(Some(&adw::WindowTitle::new("SlackMem", "")));

    if plan.has_preferences() {
        let preferences_button = gtk4::Button::new();
        preferences_button.set_icon_name("preferences-system-symbolic");
        preferences_button.set_tooltip_text(Some("Preferences"));
        {
            let plan = plan.clone();
            // AdwDialog::present accepts any widget inside a root window, so
            // the stack doubles as the presentation anchor here.
            let parent = nav_stack.clone();
            preferences_button.connect_clicked(move |_| open_preferences(&plan, &parent));
        }
        content_header.pack_end(&preferences_button);
    }

    content_box.append(&content_header);
    content_box.append(&nav_stack);
    nav_split.set_content(Some(&adw::NavigationPage::new(&content_box, "SlackMem")));

    (nav_split, nav_stack)
}

/// Build the bottom Status Card (`sidebar.status` slot host).
fn build_status_card(plan: &ShellPlan) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("card");
    card.set_margin_all(6); // relm4::RelmWidgetExt

    let title = gtk4::Label::new(Some("Status"));
    title.add_css_class("heading");
    title.set_halign(gtk4::Align::Start);
    title.set_margin_all(6);
    card.append(&title);

    let pills = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    pills.set_margin_all(6);
    if plan.status_pills.is_empty() {
        let hint = empty_state_label(
            "Sync & AI server status appear here once\ntheir modules start reporting.",
        );
        hint.set_halign(gtk4::Align::Start);
        hint.set_wrap(true);
        hint.set_xalign(0.0);
        pills.append(&hint);
    } else {
        for entry in &plan.status_pills {
            if let Some(factory) = &entry.widget {
                let pill = factory();
                pill.set_halign(gtk4::Align::Fill);
                pills.append(&pill);
            }
        }
    }
    card.append(&pills);
    card
}

/// A centered, dimmed explanation label used by all empty states.
fn empty_state_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("dim-label");
    label.set_wrap(true);
    label.set_justify(gtk4::Justification::Center);
    label.set_halign(gtk4::Align::Center);
    label.set_valign(gtk4::Align::Center);
    label.set_vexpand(true);
    label.set_margin_all(12);
    label
}

/// Open the preferences dialog (`preferences.page` / `preferences.section`
/// slots, PSD 4.3). Factories run on demand so reopened dialogs show fresh,
/// stateless views; stateful module dialogs can keep their own controllers.
fn open_preferences<W: IsA<gtk4::Widget>>(plan: &ShellPlan, parent: &W) {
    let dialog = adw::PreferencesDialog::new();
    dialog.set_title("Preferences");
    dialog.set_search_enabled(true);

    for entry in &plan.preference_pages {
        let page = match entry.widget.as_ref() {
            Some(factory) => match factory().downcast::<adw::PreferencesPage>() {
                Ok(page) => {
                    for section in plan.sections_for(entry.module_id) {
                        if let Some(factory) = &section.widget
                            && let Ok(group) = factory().downcast::<adw::PreferencesGroup>()
                        {
                            page.add(&group);
                        }
                    }
                    page
                }
                Err(widget) => {
                    tracing::warn!(
                        module = entry.module_id,
                        "preferences.page factory returned a non-AdwPreferencesPage widget; \
                         hosting an empty titled page instead"
                    );
                    empty_preferences_page(entry, widget)
                }
            },
            None => {
                tracing::warn!(
                    module = entry.module_id,
                    "preferences.page contribution carries no widget factory"
                );
                empty_preferences_page(entry, gtk4::Label::new(None).upcast())
            }
        };
        dialog.add(&page);
    }

    let orphans = plan.orphan_sections();
    if !orphans.is_empty() {
        let page = adw::PreferencesPage::new();
        page.set_title("Extensions");
        for section in orphans {
            if let Some(factory) = &section.widget
                && let Ok(group) = factory().downcast::<adw::PreferencesGroup>()
            {
                page.add(&group);
            }
        }
        dialog.add(&page);
    }

    dialog.present(Some(parent));
}

/// Fallback titled page for a `preferences.page` entry whose factory did not
/// yield an `AdwPreferencesPage` (defensive; logged by the caller).
fn empty_preferences_page(entry: &SlotPlan, _unusable: gtk4::Widget) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    page.set_title(&entry.title);
    let group = adw::PreferencesGroup::new();
    group.set_title(&format!(
        "Module '{}' contributed an unsupported preferences page widget",
        entry.module_id
    ));
    page.add(&group);
    page
}

/// Present the `modal.onboarding` trigger at startup (PSD 4.3).
///
/// The contribution may return any `AdwDialog` (preferred) or a plain
/// `gtk4::Window` (legacy path); anything else is logged and ignored so a
/// misbehaving module can never abort application startup.
fn present_onboarding(
    root: &adw::ApplicationWindow,
    entry: &SlotPlan,
    factory: &SlotWidgetFactory,
) {
    let widget = factory();
    if let Ok(dialog) = widget.clone().downcast::<adw::Dialog>() {
        dialog.present(Some(root));
    } else if let Ok(window) = widget.downcast::<gtk4::Window>() {
        window.set_transient_for(Some(root.upcast_ref::<gtk4::Window>()));
        window.present();
    } else {
        tracing::warn!(
            module = entry.module_id,
            "modal.onboarding factory returned an unsupported widget type; ignored"
        );
    }
}

/// Run the shell to completion: builds the root component on `startup` and
/// blocks in the glib main loop until the window closes (or the smoke hook
/// fires). Command-line arguments are intentionally suppressed so stray CLI
/// flags cannot trip GTK's option parsing.
///
/// # Errors
/// Returns an error when GTK cannot initialize (no usable GDK backend /
/// display available, e.g. in headless CI without `Xvfb`); callers should
/// log the diagnostic and exit non-zero — `SLACKMEM_HEADLESS=1` avoids the
/// shell entirely.
pub fn run_shell(plan: ShellPlan, commands: CommandBus) -> Result<(), gtk4::glib::BoolError> {
    // Fail fast with a typed error instead of relm4's internal unwrap.
    gtk4::init()?;
    relm4::RelmApp::new(APP_ID)
        .with_args(Vec::new())
        .run::<AppModel>(ShellInit { plan, commands });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
    use gtk4::glib::object::Cast as _;
    use std::rc::Rc;

    #[test]
    fn smoke_quit_seconds_parses_strictly() {
        // Edition 2024: process environment mutation is unsafe.
        unsafe {
            std::env::set_var(SMOKE_QUIT_ENV, "2");
            assert_eq!(smoke_quit_seconds(), Some(2));

            std::env::set_var(SMOKE_QUIT_ENV, " 30 ");
            assert_eq!(smoke_quit_seconds(), Some(30));

            std::env::set_var(SMOKE_QUIT_ENV, "soon");
            assert_eq!(smoke_quit_seconds(), None);

            std::env::set_var(SMOKE_QUIT_ENV, "-4");
            assert_eq!(smoke_quit_seconds(), None);

            std::env::remove_var(SMOKE_QUIT_ENV);
            assert_eq!(smoke_quit_seconds(), None);
        }
    }

    /// A ledger mimicking the future P2 feature set so the assembled tree can
    /// be asserted without any real module code.
    fn rich_plan() -> ShellPlan {
        let mut ledger = UiSlotRegistry::new();
        ledger.register(UiSlotContribution::live(
            UiSlot::NavPrimary,
            "assistant",
            "Ask",
            None,
            Rc::new(|| gtk4::Label::new(Some("Ask view")).upcast::<gtk4::Widget>()),
        ));
        ledger.register(UiSlotContribution::live(
            UiSlot::SidebarStatus,
            "collection.realtime_sync",
            "Sync",
            None,
            Rc::new(|| gtk4::Label::new(Some("Sync: connected")).upcast::<gtk4::Widget>()),
        ));
        ledger.register(UiSlotContribution::live(
            UiSlot::DrawerInspector,
            "search.search_explorer",
            "Thread Inspector",
            None,
            Rc::new(|| gtk4::Label::new(Some("Thread detail")).upcast::<gtk4::Widget>()),
        ));
        ledger.register(UiSlotContribution::live(
            UiSlot::PreferencesPage,
            "llm_providers",
            "AI Server",
            None,
            Rc::new(|| adw::PreferencesPage::new().upcast::<gtk4::Widget>()),
        ));
        ledger.register(UiSlotContribution::live(
            UiSlot::PreferencesSection,
            "llm_providers.ollama",
            "Ollama",
            Some("llm_providers"),
            Rc::new(|| adw::PreferencesGroup::new().upcast::<gtk4::Widget>()),
        ));
        ShellPlan::build(&ledger)
    }

    /// Widget-tree smoke test: runs on the GTK test funnel when a GDK display
    /// is available (Xvfb / broadway), skips on plain headless CI.
    #[test]
    fn shell_assembles_with_fake_module_slots() {
        crate::core::application::gtk_test::run(move || {
            let widgets = assemble_shell(&rich_plan());

            // nav.primary: exactly the contributed pages, in order.
            assert!(widgets.nav_stack.child_by_name("assistant").is_some());
            assert!(widgets.nav_stack.child_by_name("getting-started").is_none());
            assert_eq!(
                widgets
                    .nav_stack
                    .visible_child_name()
                    .map(|s| s.to_string()),
                Some("assistant".to_string()),
                "first contributed nav page must be visible"
            );

            // drawer.inspector: page mounted, drawer starts hidden.
            assert!(
                widgets
                    .drawer_stack
                    .child_by_name("search.search_explorer")
                    .is_some()
            );
            assert!(!widgets.drawer_split.shows_sidebar());

            // Open/focus + close cycle (the OpenThreadDrawer update path).
            widgets
                .drawer_stack
                .set_visible_child_name("search.search_explorer");
            widgets.drawer_split.set_show_sidebar(true);
            assert!(widgets.drawer_split.shows_sidebar());
            widgets.drawer_split.set_show_sidebar(false);
            assert!(!widgets.drawer_split.shows_sidebar());

            // status card: the pill factory got mounted into the bottom card.
            let card = build_status_card(&rich_plan());
            let title = card.first_child().expect("card has children");
            let pills_box = title.next_sibling().expect("pills box follows title");
            assert_eq!(pills_box.observe_children().n_items(), 1);
        });
    }

    #[test]
    fn shell_assembles_empty_registry_without_pages() {
        crate::core::application::gtk_test::run(|| {
            let widgets = assemble_shell(&ShellPlan::default());

            assert_eq!(
                widgets
                    .nav_stack
                    .visible_child_name()
                    .map(|s| s.to_string()),
                Some("getting-started".to_string()),
                "shell-owned empty state must cover a featureless registry"
            );
            assert!(
                widgets.drawer_stack.child_by_name("drawer-empty").is_some(),
                "drawer host must show its placeholder when nothing contributes"
            );
        });
    }
}
