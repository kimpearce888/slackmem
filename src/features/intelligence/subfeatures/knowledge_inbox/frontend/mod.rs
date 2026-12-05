//! GTK frontend of the `intelligence.knowledge_inbox` subfeature
//! (PSD 6.x, tasks.json `P5-03`): the primary-nav **Knowledge Inbox**.
//!
//! * kind filter chips (Decisions / Action Items / Risks / Open
//!   Questions, with open-item counts),
//! * an `Assigned to Me` toggle,
//! * knowledge cards (kind chip, confidence, summary) with
//!   Resolve / Dismiss actions and an Evidence button that publishes
//!   `UiCommand::OpenThreadDrawer` — the evidence quote drawer jump,
//! * plain widget builder over the pure backend + the extractor's own
//!   SQL store (PSD 4.3); `refresh_cards` is the single re-query path,
//!   re-entered by the card actions through an `Rc<dyn Fn()>` (no
//!   cycle — it is a free function).

use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{glib, Button, Label};
use tracing::{info, warn};

use crate::core::communication::{CommandBus, UiCommand};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::intelligence::shared::knowledge_store::{
    load_inbox_items, set_item_status, KnowledgeRow, STATUS_DISMISSED, STATUS_OPEN,
    STATUS_RESOLVED,
};
use super::backend::view_model::{self, InboxCard, InboxFilter};

/// State shared by the widget factory (captured at module `init`).
#[derive(Clone)]
pub struct InboxState {
    /// UI-command channel (PSD 4.2) — the Evidence button jumps to the
    /// item's thread in the Thread Inspector Drawer.
    pub commands: CommandBus,
    /// Composition-root DatabaseHost slot.
    pub host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
}

/// Resolve the single workspace id + my user id (own SQL).
fn resolve_identity(host: &Arc<DatabaseHost>) -> Result<(String, String), String> {
    host.with_connection(|connection| {
        let workspace: String = connection
            .query_row(crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL, [], |row| row.get(0))?;
        // The me user id: the author of the most recent message (this
        // build's sync identity is the workspace owner).
        let me: String = match connection.query_row(
            "SELECT user_id FROM messages WHERE user_id IS NOT NULL
             ORDER BY ts DESC LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        ) {
            Ok(id) => id,
            Err(rusqlite::Error::QueryReturnedNoRows) => String::new(),
            Err(err) => return Err(err),
        };
        Ok((workspace, me))
    })
    .map_err(|err| err.to_string())
}

/// Build one knowledge card with working actions.
fn card_widget(card: &InboxCard, state: &Arc<InboxState>, refresh: std::rc::Rc<dyn Fn()>) -> gtk4::Box {
    let row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    row_box.add_css_class("card");

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let kind_chip = Label::new(Some(&card.kind_label));
    kind_chip.add_css_class("heading");
    header.append(&kind_chip);
    let confidence = Label::new(Some(&card.confidence_label));
    confidence.add_css_class("dimmed");
    header.append(&confidence);
    let status = Label::new(Some(&card.status_label));
    status.add_css_class("dimmed");
    header.append(&status);
    row_box.append(&header);

    let summary = Label::new(Some(&card.summary_label));
    summary.set_wrap(true);
    summary.set_xalign(0.0);
    row_box.append(&summary);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let resolve = Button::with_label("Resolve");
    resolve.add_css_class("suggested-action");
    let dismiss = Button::with_label("Dismiss");
    let evidence = Button::with_label("Evidence");
    evidence.add_css_class("flat");
    actions.append(&resolve);
    actions.append(&dismiss);
    actions.append(&evidence);
    row_box.append(&actions);

    let item_id = card.row.id;
    {
        let host_slot = Arc::clone(&state.host_slot);
        let refresh = std::rc::Rc::clone(&refresh);
        resolve.connect_clicked(move |_| {
            info!(item_id, "inbox resolve clicked");
            let host_slot = Arc::clone(&host_slot);
            let refresh = std::rc::Rc::clone(&refresh);
            glib::spawn_future_local(async move {
                if let Some(host) = host_slot.get().cloned() {
                    match set_item_status(&host, item_id, STATUS_RESOLVED) {
                        Ok(()) => info!(item_id, "resolve persisted"),
                        Err(error) => warn!(item_id, %error, "resolve persist failed"),
                    }
                    refresh();
                } else {
                    warn!(item_id, "resolve skipped: no database host");
                }
            });
        });
    }
    {
        let host_slot = Arc::clone(&state.host_slot);
        let refresh = std::rc::Rc::clone(&refresh);
        dismiss.connect_clicked(move |_| {
            info!(item_id, "inbox dismiss clicked");
            let host_slot = Arc::clone(&host_slot);
            let refresh = std::rc::Rc::clone(&refresh);
            glib::spawn_future_local(async move {
                if let Some(host) = host_slot.get().cloned() {
                    match set_item_status(&host, item_id, STATUS_DISMISSED) {
                        Ok(()) => info!(item_id, "dismiss persisted"),
                        Err(error) => warn!(item_id, %error, "dismiss persist failed"),
                    }
                    refresh();
                } else {
                    warn!(item_id, "dismiss skipped: no database host");
                }
            });
        });
    }
    {
        let host_slot = Arc::clone(&state.host_slot);
        let commands = state.commands.clone();
        let channel_id = card.row.channel_id.clone();
        let thread_ts = card.row.thread_ts.clone();
        evidence.connect_clicked(move |button| {
            // Reveal the drawer immediately; the thread content follows
            // once the workspace identity resolves. The old publish used
            // an empty workspace id, and `load_thread_chunks(host, "", …)`
            // matched zero rows — the drawer opened with an empty stack
            // (QA diag s0p).
            info!(item_id, "inbox evidence clicked");
            let _ = button.activate_action("open-thread-drawer", None);
            let host_slot = Arc::clone(&host_slot);
            let commands = commands.clone();
            let channel_id = channel_id.clone();
            let thread_ts = thread_ts.clone();
            // The workspace resolve is a BLOCKING SQLite read that must
            // stay off the main thread: inside spawn_future_local it
            // froze the main loop behind the extraction worker's write
            // transactions, delaying the drawer reveal past the QA
            // assertion window (diag s0p2: sidebar still closed 3s
            // after the click). The command bus is a tokio broadcast —
            // thread-safe to publish from here.
            std::thread::spawn(move || {
                let Some(host) = host_slot.get().cloned() else {
                    warn!(item_id, "evidence skipped: no database host");
                    return;
                };
                match resolve_identity(&host) {
                    Ok((workspace_id, _me)) => commands.publish(UiCommand::OpenThreadDrawer {
                        workspace_id,
                        channel_id,
                        thread_ts: Some(thread_ts),
                    }),
                    Err(error) => warn!(item_id, %error, "evidence workspace resolve failed"),
                }
            });
        });
    }
    row_box
}

/// The single re-query path: rebuilds cards + chip badges with the
/// active filters (runs on the GLib main context).
fn refresh_cards(
    state: &Arc<InboxState>,
    filter: &std::rc::Rc<std::cell::RefCell<InboxFilter>>,
    cards_box: &gtk4::Box,
    empty_label: &Label,
    filter_row: &gtk4::Box,
) {
    let state = state.clone();
    let filter = std::rc::Rc::clone(filter);
    let cards_box = cards_box.clone();
    let empty_label = empty_label.clone();
    let filter_row = filter_row.clone();
    glib::spawn_future_local(async move {
        while let Some(child) = cards_box.first_child() {
            cards_box.remove(&child);
        }
        let Some(host) = state.host_slot.get().cloned() else {
            return;
        };
        let Ok((workspace, me)) = resolve_identity(&host) else {
            return;
        };

        let current = filter.borrow();
        let statuses: Vec<&str> = if current.include_completed {
            vec![STATUS_OPEN, STATUS_RESOLVED, STATUS_DISMISSED]
        } else {
            vec![STATUS_OPEN]
        };
        let kinds: Vec<String> = current.kinds.clone();
        let kinds_ref: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let rows: Vec<KnowledgeRow> =
            load_inbox_items(&host, &workspace, &statuses, &kinds_ref)
                .unwrap_or_default();
        let all_rows: Vec<KnowledgeRow> =
            load_inbox_items(&host, &workspace, &[STATUS_OPEN], &[])
                .unwrap_or_default();
        drop(current);

        let cards = view_model::build_cards(&rows, &me, &filter.borrow());
        empty_label.set_visible(cards.is_empty());
        for card in &cards {
            // The card's actions re-enter this same free function —
            // no Rc cycle (it captures only state + widgets).
            let card_refresh: std::rc::Rc<dyn Fn()> = {
                let state = state.clone();
                let filter = std::rc::Rc::clone(&filter);
                let cards_box = cards_box.clone();
                let empty_label = empty_label.clone();
                let filter_row = filter_row.clone();
                std::rc::Rc::new(move || {
                    refresh_cards(&state, &filter, &cards_box, &empty_label, &filter_row);
                })
            };
            cards_box.append(&card_widget(card, &state, card_refresh));
        }

        // Chip badges (one button per kind, with open counts).
        while let Some(child) = filter_row.first_child() {
            filter_row.remove(&child);
        }
        let counts = view_model::kind_counts(&all_rows);
        for (index, (_, count)) in counts.iter().enumerate() {
            let (label, value) = view_model::KIND_OPTIONS[index];
            let chip = Button::with_label(&format!("{label} ({count})"));
            chip.add_css_class("flat");
            if filter.borrow().kinds.contains(&value.to_string()) {
                chip.add_css_class("suggested-action");
            }
            let filter = std::rc::Rc::clone(&filter);
            let state = state.clone();
            let cards_box = cards_box.clone();
            let empty_label = empty_label.clone();
            let filter_row_for_click = filter_row.clone();
            let value = value.to_string();
            chip.connect_clicked(move |_| {
                let mut current = filter.borrow_mut();
                if current.kinds.contains(&value) {
                    current.kinds.retain(|kind| kind != &value);
                } else {
                    current.kinds.push(value.clone());
                }
                drop(current);
                refresh_cards(
                    &state,
                    &filter,
                    &cards_box,
                    &empty_label,
                    &filter_row_for_click,
                );
            });
            filter_row.append(&chip);
        }
    });
}

/// The primary-nav Knowledge Inbox page (PSD 6.x).
pub fn build_knowledge_inbox(state: &Arc<InboxState>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(24);
    root.set_margin_bottom(24);
    root.set_margin_start(24);
    root.set_margin_end(24);

    let title = Label::new(Some("Knowledge Inbox"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    root.append(&title);

    // Filter rows: kind chips + Assigned to Me toggle.
    let filter_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    root.append(&filter_row);

    // Cards list.
    let scrolled = gtk4::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let cards_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    scrolled.set_child(Some(&cards_box));
    root.append(&scrolled);

    let empty_label = Label::new(Some(
        "No knowledge items yet — the extraction worker fills this inbox \
         from settled threads.",
    ));
    empty_label.add_css_class("dimmed");
    empty_label.set_wrap(true);
    empty_label.set_xalign(0.0);
    root.append(&empty_label);

    // Mutable shared filter state.
    let filter = std::rc::Rc::new(std::cell::RefCell::new(InboxFilter::default()));

    // Kind chips (badges refresh inside refresh_cards).
    for (label, value) in view_model::KIND_OPTIONS {
        let chip = Button::with_label(&label.replace(" ", " "));
        chip.add_css_class("flat");
        let filter = std::rc::Rc::clone(&filter);
        let state = state.clone();
        let cards_box = cards_box.clone();
        let empty_label = empty_label.clone();
        let filter_row_for_click = filter_row.clone();
        let value = value.to_string();
        chip.connect_clicked(move |_| {
            let mut current = filter.borrow_mut();
            if current.kinds.contains(&value) {
                current.kinds.retain(|kind| kind != &value);
            } else {
                current.kinds.push(value.clone());
            }
            drop(current);
            refresh_cards(
                &state,
                &filter,
                &cards_box,
                &empty_label,
                &filter_row_for_click,
            );
        });
        filter_row.append(&chip);
    }

    // Assigned to Me toggle.
    let assigned = gtk4::ToggleButton::with_label("Assigned to Me");
    assigned.add_css_class("flat");
    {
        let filter = std::rc::Rc::clone(&filter);
        let state = state.clone();
        let cards_box = cards_box.clone();
        let empty_label = empty_label.clone();
        let filter_row = filter_row.clone();
        assigned.connect_toggled(move |button| {
            filter.borrow_mut().assigned_to_me = button.is_active();
            refresh_cards(&state, &filter, &cards_box, &empty_label, &filter_row);
        });
    }
    filter_row.append(&assigned);

    // Initial load.
    refresh_cards(&state, &filter, &cards_box, &empty_label, &filter_row);

    // Live refresh: the extraction worker writes while the page is open;
    // re-query on a bounded timer so the view fills in without user
    // interaction (the empty-state text promises exactly this). The
    // timer stops itself once the page widgets are gone.
    {
        let state = std::sync::Arc::downgrade(state);
        let filter = std::rc::Rc::downgrade(&filter);
        let cards_box = cards_box.downgrade();
        let empty_label = empty_label.downgrade();
        let filter_row = filter_row.downgrade();
        // Change detection: the tick re-queries the OPEN row set and only
        // rebuilds when it actually changed. Rebuilding identical widgets
        // every 10s destroyed live a11y targets mid-interaction — AT-SPI
        // do_action on a just-destroyed button returns True with no
        // handler run (QA: CLICKED Evidence, zero handler logs).
        let last_key: std::rc::Rc<std::cell::RefCell<Option<Vec<(i64, String)>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let probe_key = std::rc::Rc::clone(&last_key);
        glib::timeout_add_seconds_local(10, move || {
            match (
                state.upgrade(),
                filter.upgrade(),
                cards_box.upgrade(),
                empty_label.upgrade(),
                filter_row.upgrade(),
            ) {
                (
                    Some(state),
                    Some(filter),
                    Some(cards_box),
                    Some(empty_label),
                    Some(filter_row),
                ) => {
                    let mut unchanged = false;
                    if let Some(host) = state.host_slot.get().cloned() {
                        if let Ok((workspace, _me)) = resolve_identity(&host) {
                            if let Ok(rows) =
                                load_inbox_items(&host, &workspace, &[STATUS_OPEN], &[])
                            {
                                let key: Vec<(i64, String)> = rows
                                    .iter()
                                    .map(|row| (row.id, row.status.clone()))
                                    .collect();
                                let mut seen = probe_key.borrow_mut();
                                if seen.as_ref() == Some(&key) {
                                    unchanged = true;
                                } else {
                                    *seen = Some(key);
                                }
                            }
                        }
                    }
                    if !unchanged {
                        refresh_cards(&state, &filter, &cards_box, &empty_label, &filter_row);
                    }
                    glib::ControlFlow::Continue
                }
                _ => glib::ControlFlow::Break,
            }
        });
    }

    root.upcast::<gtk4::Widget>()
}
