//! GTK frontends of the `search.search_explorer` subfeature (PSD 6.2,
//! tasks.json `P3-04`).
//!
//! * [`build_search_view`] — the primary-nav Search page: query entry,
//!   removable filter pills (PSD 6.2 shared-layer prefilter tokens),
//!   results list with `<b>` snippet highlighting and slack:// deep links;
//!   every result's `Inspect thread` button publishes
//!   `UiCommand::OpenThreadDrawer` and reveals the shell drawer via the
//!   `open-thread-drawer` GAction.
//! * [`build_inspector_drawer`] — the `drawer.inspector` page listening to
//!   `UiCommand::OpenThreadDrawer`: renders the thread's chunk series
//!   oldest-first with web/`slack://` deep links.
//!
//! Both factories are plain widget builders (PSD 4.3 `SlotWidgetFactory`
//! contract) driven by a shared [`ExplorerState`]; the P2-07 idiom keeps
//! them thin over the pure backend.

use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{glib, Button, Label, LinkButton, ListBox, ListBoxRow};

use crate::core::communication::{CommandBus, UiCommand};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::features::search::shared::retriever::take_retriever;
use super::backend::{deep_link, inspector, snippets, state};

/// State shared by both factories (captured at module `init`, PSD 4.3).
#[derive(Clone)]
pub struct ExplorerState {
    /// Composition-root DatabaseHost slot (filled by migrations before the
    /// shell mounts any widget).
    pub host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// UI-command channel (PSD 4.2).
    pub commands: CommandBus,
}

impl ExplorerState {
    fn host(&self) -> Option<Arc<DatabaseHost>> {
        self.host_slot.get().cloned()
    }
}

fn dim_label(text: &str) -> Label {
    let label = Label::new(Some(text));
    label.add_css_class("dim-label");
    label.set_wrap(true);
    label.set_xalign(0.0);
    label
}

fn card(summary: &inspector::ChunkSummary, terms: &[String], state: &ExplorerState) -> ListBoxRow {
    let row = ListBoxRow::new();
    let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    box_.set_margin_top(6);
    box_.set_margin_bottom(6);
    box_.set_margin_start(10);
    box_.set_margin_end(10);

    let header = Label::new(None);
    header.set_markup(&format!(
        "<b>{}</b>",
        snippets::escape_markup(&summary.header)
    ));
    header.set_wrap(true);
    header.set_xalign(0.0);
    box_.append(&header);

    let snippet = Label::new(None);
    snippet.set_markup(&snippets::highlight_snippet(&summary.body, terms, 280));
    snippet.set_wrap(true);
    snippet.set_xalign(0.0);
    box_.append(&snippet);

    let meta = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let where_label = dim_label(if summary.channel_name.is_empty() {
        &summary.channel_id
    } else {
        &summary.channel_name
    });
    meta.append(&where_label);
    let web = LinkButton::with_label(
        &deep_link::slack_web_url(
            &summary.workspace_id,
            &summary.channel_id,
            summary.thread_ts.as_deref(),
        ),
        "Open in browser",
    );
    web.set_hexpand(true);
    web.set_halign(gtk4::Align::End);
    meta.append(&web);
    box_.append(&meta);

    if summary.thread_ts.is_some() {
        let inspect = Button::with_label("Inspect thread");
        let drawer_state = state.clone();
        let workspace = summary.workspace_id.clone();
        let channel = summary.channel_id.clone();
        let thread_ts = summary.thread_ts.clone().expect("thread chunk");
        inspect.connect_clicked(move |button| {
            drawer_state.commands.publish(UiCommand::OpenThreadDrawer {
                workspace_id: workspace.clone(),
                channel_id: channel.clone(),
                thread_ts: Some(thread_ts.clone()),
            });
            let _ = button.activate_action("open-thread-drawer", None);
        });
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        actions.append(&inspect);
        box_.append(&actions);
    }

    row.set_child(Some(&box_));
    row
}

fn set_rows(list: &ListBox, rows: Vec<ListBoxRow>) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for row in rows {
        list.append(&row);
    }
}

/// Run the hybrid retrieval + result assembly (main thread).
async fn run_search(
    state: &ExplorerState,
    raw: &str,
    list: &ListBox,
    pill_row: &gtk4::Box,
    entry: &gtk4::SearchEntry,
) {
    let terms: Vec<String> = crate::features::search::shared::prefilter::parse(raw).text;
    let host = state.host();
    let retriever = take_retriever();
    let workspace = host.as_ref().and_then(|host| inspector::default_workspace(host));
    let rows = match (host, retriever, workspace) {
        (Some(host), Some(retriever), Some(workspace)) => {
            match retriever.retrieve(&workspace, raw).await {
                Ok(hits) => {
                    let ids: Vec<i64> = hits.iter().map(|hit| hit.hit.chunk_id).collect();
                    match inspector::load_chunk_summaries(&host, &workspace, &ids) {
                        Ok(summaries) => summaries
                            .iter()
                            .map(|summary| card(summary, &terms, state))
                            .collect(),
                        Err(err) => vec![error_row(&err)],
                    }
                }
                Err(err) => vec![error_row(&err)],
            }
        }
        _ => vec![error_row("Search is warming up — no retriever attached yet.")],
    };
    if rows.is_empty() {
        set_rows(list, vec![hint_row("No results for this query.")]);
    } else {
        set_rows(list, rows);
    }
    refresh_pills(pill_row, raw, list, entry, state);
}

fn hint_row(text: &str) -> ListBoxRow {
    let row = ListBoxRow::new();
    let label = dim_label(text);
    label.set_margin_top(12);
    row.set_child(Some(&label));
    row
}

fn error_row(text: &str) -> ListBoxRow {
    hint_row(&format!("⚠ {text}"))
}

/// Rebuild the removable pill row for one raw query (PSD 6.2 pills).
fn refresh_pills(
    pill_row: &gtk4::Box,
    raw: &str,
    list: &ListBox,
    entry: &gtk4::SearchEntry,
    state: &ExplorerState,
) {
    while let Some(child) = pill_row.first_child() {
        pill_row.remove(&child);
    }
    for pill in state::pills_for(raw) {
        let button = Button::with_label(&format!("{} ✕", pill.label));
        button.add_css_class("flat");
        let raw = raw.to_string();
        let token = pill.token.clone();
        let list = list.clone();
        let pill_box = pill_row.clone();
        let entry = entry.clone();
        let state = state.clone();
        button.connect_clicked(move |_| {
            let next = state::remove_token(&raw, &token);
            entry.set_text(&next);
            let view_state = state.clone();
            let list = list.clone();
            let pill_box = pill_box.clone();
            let entry = entry.clone();
            glib::spawn_future_local(async move {
                run_search(&view_state, &next, &list, &pill_box, &entry).await;
            });
        });
        pill_row.append(&button);
    }
    pill_row.set_visible(!raw.is_empty());
}

/// The primary-nav Search page (PSD 6.2 `Search` view).
pub fn build_search_view(state: &Arc<ExplorerState>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(24);
    root.set_margin_bottom(24);
    root.set_margin_start(24);
    root.set_margin_end(24);

    let title = Label::new(Some("Search"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    root.append(&title);
    root.append(&dim_label(
        "Hybrid retrieval — BM25 + semantic vectors fused with Reciprocal Rank Fusion. \
         Structured filters: #channel, @user, from:YYYY-MM-DD, to:YYYY-MM-DD.",
    ));

    let entry = gtk4::SearchEntry::new();
    entry.set_placeholder_text(Some("Search… e.g. #eng-platform kubernetes from:2025-10-01"));
    entry.set_hexpand(true);
    root.append(&entry);

    let pill_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    pill_row.set_visible(false);
    root.append(&pill_row);

    let scrolled = gtk4::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let list = ListBox::new();
    list.add_css_class("navigation-sidebar");
    list.set_selection_mode(gtk4::SelectionMode::None);
    scrolled.set_child(Some(&list));
    root.append(&scrolled);
    set_rows(
        &list,
        vec![hint_row(
            "Search every indexed thread and channel message. Try: \
             #eng-platform kubernetes   ·   @alex.rivera rollout   ·   postmortem from:2025-10-01",
        )],
    );

    let view_state = state.clone();
    entry.connect_activate(move |entry| {
        let raw = entry.text().to_string();
        let state = view_state.clone();
        let list = list.clone();
        let pill_row = pill_row.clone();
        let entry = entry.clone();
        glib::spawn_future_local(async move {
            run_search(&state, &raw, &list, &pill_row, &entry).await;
        });
    });

    root.upcast::<gtk4::Widget>()
}

/// The `drawer.inspector` Thread Inspector page (PSD 6.2), listening to
/// `UiCommand::OpenThreadDrawer` (PSD 4.2).
pub fn build_inspector_drawer(state: &Arc<ExplorerState>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let title = Label::new(Some("Thread Inspector"));
    title.add_css_class("title-3");
    title.set_xalign(0.0);
    root.append(&title);

    let subtitle = dim_label("Thread chunks appear here when you inspect a search result.");
    root.append(&subtitle);

    let scrolled = gtk4::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let cards = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    scrolled.set_child(Some(&cards));
    root.append(&scrolled);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let web = LinkButton::with_label("https://app.slack.com", "Open in browser");
    let slack = LinkButton::with_label("slack://channel", "Open in Slack");
    web.set_visible(false);
    slack.set_visible(false);
    footer.append(&web);
    footer.append(&slack);
    root.append(&footer);

    // UiCommand::OpenThreadDrawer → drawer content (PSD 4.2 bridge). The
    // loop runs on the GLib main context (spawn_future_local accepts
    // !Send futures), so widget updates are inline and main-thread.
    let drawer_state = Arc::clone(state);
    let mut command_rx = drawer_state.commands.subscribe();
    glib::spawn_future_local(async move {
        loop {
            let Ok(command) = command_rx.recv().await else {
                break; // bus dropped or lagged past capacity
            };
            let UiCommand::OpenThreadDrawer {
                workspace_id,
                channel_id,
                thread_ts,
            } = command
            else {
                continue;
            };
            let Some(ts) = thread_ts else {
                continue;
            };
            let Some(host) = drawer_state.host() else {
                continue;
            };
            match inspector::load_thread_chunks(&host, &workspace_id, &channel_id, &ts) {
                Ok(chunks) if !chunks.is_empty() => {
                    let channel = chunks[0].channel_name.clone();
                    while let Some(child) = cards.first_child() {
                        cards.remove(&child);
                    }
                    for chunk in &chunks {
                        let card_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                        let header = Label::new(None);
                        header.set_markup(&format!(
                            "<b>{}</b>",
                            snippets::escape_markup(&chunk.header)
                        ));
                        header.set_wrap(true);
                        header.set_xalign(0.0);
                        card_box.append(&header);
                        let body = Label::new(Some(&chunk.body));
                        body.set_wrap(true);
                        body.set_selectable(true);
                        body.set_xalign(0.0);
                        card_box.append(&body);
                        cards.append(&card_box);
                    }
                    subtitle.set_text(&format!("#{} · {} chunk(s)", channel, chunks.len()));
                    web.set_uri(&deep_link::slack_web_url(
                        &workspace_id,
                        &channel_id,
                        Some(&ts),
                    ));
                    slack.set_uri(&deep_link::slack_deep_link(
                        &workspace_id,
                        &channel_id,
                        Some(&ts),
                    ));
                    web.set_visible(true);
                    slack.set_visible(true);
                }
                Ok(_) => subtitle.set_text("Thread not found (index may have been re-chunked)."),
                Err(err) => subtitle.set_text(&format!("Failed to load thread: {err}")),
            }
        }
    });

    root.upcast::<gtk4::Widget>()
}
