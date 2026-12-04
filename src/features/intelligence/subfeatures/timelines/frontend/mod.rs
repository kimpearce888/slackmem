//! GTK frontend of the `intelligence.timelines` subfeature (PSD 7,
//! tasks.json `P5-04`): the primary-nav **Timelines** view.
//!
//! * topic chips (label + member count, largest first),
//! * a chronological milestone list per topic: date label, kind chip,
//!   statement, the superseded trail (`→ superseded by …`), and the
//!   thread citation chip,
//! * an Evidence button per milestone publishing
//!   `UiCommand::OpenThreadDrawer` (the citation jump),
//! * one refresh path re-queries the store on the GLib main context;
//!   the clustering pass runs on module start (the workspace pass).

use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{glib, Button, Label};

use crate::core::communication::{CommandBus, UiCommand};
use crate::core::shared_services::database_host::DatabaseHost;
use super::backend::view_model::build_timeline;
use super::services::store::{load_topic_links, load_topics, TopicRow};

/// State shared by the widget factory (captured at module `init`).
#[derive(Clone)]
pub struct TimelinesState {
    /// UI-command channel (PSD 4.2) — the Evidence button jumps to the
    /// cited thread in the Thread Inspector Drawer.
    pub commands: CommandBus,
    /// Composition-root DatabaseHost slot.
    pub host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
}

/// Resolve the single workspace id (own SQL).
fn resolve_workspace(host: &Arc<DatabaseHost>) -> Result<String, String> {
    host.with_connection(|connection| {
        connection.query_row(crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL, [], |row| row.get(0))
    })
    .map_err(|err| err.to_string())
}

/// Build one milestone row: date + kind + statement (+ trail + citation
/// + Evidence action).
fn milestone_widget(
    milestone: &super::backend::view_model::Milestone,
    state: &Arc<TimelinesState>,
) -> gtk4::Box {
    let row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    row_box.add_css_class("card");

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let date = Label::new(Some(&milestone.date_label));
    date.add_css_class("dimmed");
    header.append(&date);
    let kind = Label::new(Some(&milestone.kind_label));
    kind.add_css_class("heading");
    header.append(&kind);
    if milestone.is_superseded {
        let badge = Label::new(Some("superseded"));
        badge.add_css_class("dimmed");
        header.append(&badge);
    }
    row_box.append(&header);

    let statement = Label::new(Some(&milestone.link.statement));
    statement.set_wrap(true);
    statement.set_xalign(0.0);
    row_box.append(&statement);

    if let Some(successor) = &milestone.superseded_by_statement {
        let trail = Label::new(Some(&format!("→ superseded by: {successor}")));
        trail.set_wrap(true);
        trail.set_xalign(0.0);
        trail.add_css_class("dimmed");
        row_box.append(&trail);
    }

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let citation = Label::new(Some(&milestone.citation_label));
    citation.add_css_class("dimmed");
    footer.append(&citation);
    let evidence = Button::with_label("Evidence");
    evidence.add_css_class("flat");
    {
        let commands = state.commands.clone();
        let channel_id = milestone.link.channel_id.clone();
        let thread_ts = milestone.link.thread_ts.clone();
        evidence.connect_clicked(move |button| {
            commands.publish(UiCommand::OpenThreadDrawer {
                workspace_id: String::new(),
                channel_id: channel_id.clone(),
                thread_ts: Some(thread_ts.clone()),
            });
            let _ = button.activate_action("open-thread-drawer", None);
        });
    }
    footer.append(&evidence);
    row_box.append(&footer);

    row_box
}

/// The primary-nav Timelines page (PSD 7).
pub fn build_timelines(state: &Arc<TimelinesState>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(24);
    root.set_margin_bottom(24);
    root.set_margin_start(24);
    root.set_margin_end(24);

    let title = Label::new(Some("Timelines"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    root.append(&title);

    // Topic chips row.
    let chips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    root.append(&chips_row);

    // Sections list.
    let scrolled = gtk4::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let sections_box = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    scrolled.set_child(Some(&sections_box));
    root.append(&scrolled);

    let empty_label = Label::new(Some(
        "No topics yet — the clustering pass builds timelines from the \
         knowledge store (run it from the extraction worker).",
    ));
    empty_label.add_css_class("dimmed");
    empty_label.set_wrap(true);
    empty_label.set_xalign(0.0);
    root.append(&empty_label);

    // The selected topic filter (None = all topics).
    let selected: std::rc::Rc<std::cell::RefCell<Option<i64>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));

    // Initial load (the free refresh function is the single re-entry
    // path for chips and the initial paint alike).
    refresh_timelines(state, &selected, &chips_row, &sections_box, &empty_label);

    // Live refresh: the clustering worker re-runs every 60s and writes
    // topics/links while the page is open; re-query on a bounded timer
    // so the timelines fill in without user interaction. The timer
    // stops itself once the page widgets are gone.
    {
        let state = std::sync::Arc::downgrade(state);
        let selected = std::rc::Rc::downgrade(&selected);
        let chips_row = chips_row.downgrade();
        let sections_box = sections_box.downgrade();
        let empty_label = empty_label.downgrade();
        glib::timeout_add_seconds_local(15, move || {
            match (
                state.upgrade(),
                selected.upgrade(),
                chips_row.upgrade(),
                sections_box.upgrade(),
                empty_label.upgrade(),
            ) {
                (
                    Some(state),
                    Some(selected),
                    Some(chips_row),
                    Some(sections_box),
                    Some(empty_label),
                ) => {
                    refresh_timelines(
                        &state,
                        &selected,
                        &chips_row,
                        &sections_box,
                        &empty_label,
                    );
                    glib::ControlFlow::Continue
                }
                _ => glib::ControlFlow::Break,
            }
        });
    }

    root.upcast::<gtk4::Widget>()
}

/// The single re-query path: rebuild chips + sections with the active
/// topic filter (runs on the GLib main context).
fn refresh_timelines(
    state: &Arc<TimelinesState>,
    selected: &std::rc::Rc<std::cell::RefCell<Option<i64>>>,
    chips_row: &gtk4::Box,
    sections_box: &gtk4::Box,
    empty_label: &Label,
) {
    let state = state.clone();
    let selected = std::rc::Rc::clone(selected);
    let chips_row = chips_row.clone();
    let sections_box = sections_box.clone();
    let empty_label = empty_label.clone();
    glib::spawn_future_local(async move {
        while let Some(child) = chips_row.first_child() {
            chips_row.remove(&child);
        }
        while let Some(child) = sections_box.first_child() {
            sections_box.remove(&child);
        }
        let Some(host) = state.host_slot.get().cloned() else {
            return;
        };
        let Ok(workspace) = resolve_workspace(&host) else {
            return;
        };
        let topics: Vec<TopicRow> = load_topics(&host, &workspace).unwrap_or_default();
        empty_label.set_visible(topics.is_empty());

        // Topic chips (All + one per topic, largest first).
        let all_chip = Button::with_label("All");
        all_chip.add_css_class("flat");
        if selected.borrow().is_none() {
            all_chip.add_css_class("suggested-action");
        }
        {
            let selected = std::rc::Rc::clone(&selected);
            let state = state.clone();
            let chips_row = chips_row.clone();
            let sections_box = sections_box.clone();
            let empty_label = empty_label.clone();
            all_chip.connect_clicked(move |_| {
                *selected.borrow_mut() = None;
                refresh_timelines(&state, &selected, &chips_row, &sections_box, &empty_label);
            });
        }
        chips_row.append(&all_chip);
        for topic in &topics {
            let chip =
                Button::with_label(&format!("{} ({})", topic.label, topic.item_count));
            chip.add_css_class("flat");
            if selected.borrow().as_ref() == Some(&topic.id) {
                chip.add_css_class("suggested-action");
            }
            let selected = std::rc::Rc::clone(&selected);
            let state = state.clone();
            let chips_row_for_click = chips_row.clone();
            let sections_box = sections_box.clone();
            let empty_label = empty_label.clone();
            let topic_id = topic.id;
            chip.connect_clicked(move |_| {
                *selected.borrow_mut() = Some(topic_id);
                refresh_timelines(
                    &state,
                    &selected,
                    &chips_row_for_click,
                    &sections_box,
                    &empty_label,
                );
            });
            chips_row.append(&chip);
        }

        // Sections (filtered by the selected chip).
        let visible: Vec<TopicRow> = match *selected.borrow() {
            Some(topic_id) => topics
                .iter()
                .filter(|topic| topic.id == topic_id)
                .cloned()
                .collect(),
            None => topics.clone(),
        };
        let links_by_topic: Vec<(i64, _)> = visible
            .iter()
            .map(|topic| {
                (
                    topic.id,
                    load_topic_links(&host, &workspace, topic.id).unwrap_or_default(),
                )
            })
            .collect();
        for section in build_timeline(&visible, &links_by_topic) {
            let section_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            let heading = Label::new(Some(&format!(
                "{} — {} milestones",
                section.topic.label,
                section.milestones.len()
            )));
            heading.add_css_class("heading");
            heading.set_xalign(0.0);
            section_box.append(&heading);
            for milestone in &section.milestones {
                section_box.append(&milestone_widget(milestone, &state));
            }
            sections_box.append(&section_box);
        }
    });
}
