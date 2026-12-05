//! GTK frontend of the `qa.ask_view` subfeature (PSD 6.2, tasks.json
//! `P4-03`): the primary-nav **Ask** view.
//!
//! * mode selector (Ask / Decisions / Timeline / Summary),
//! * scope filter chips (`All` + `#channel` quick-scopes over the raw
//!   query, PSD 6.2 prefilter tokens),
//! * streaming Markdown response rendering (Pango re-render per delta),
//! * clickable `[Mx]` citation pills publishing
//!   `UiCommand::OpenThreadDrawer` + the shell's `open-thread-drawer`
//!   GAction (exact-message jump),
//! * graceful offline-LLM banner when no provider is connected.
//!
//! Plain widget builder over the core bridges (PSD 4.3); the streaming
//! loop runs on the GLib main context via `spawn_future_local` and the
//! `[Mx]` verification uses the qa feature's own `shared` logic.

use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{glib, Button, Label, ToggleButton};

use crate::core::communication::{CommandBus, UiCommand};
use crate::core::shared_services::answer_bridge::{
    take_finalize_answer, take_prepare_prompt, PreparedPromptLite,
};
use crate::core::shared_services::database_host::DatabaseHost;
use crate::core::shared_services::llm_bridge::{take_stream_answer, LlmStreamEvent};
use crate::features::qa::shared::CitationStream;
use super::backend::view_model;

/// State shared by the widget factory (captured at module `init`, PSD 4.3).
#[derive(Clone)]
pub struct AskState {
    /// UI-command channel (PSD 4.2) — citation pills publish
    /// `OpenThreadDrawer` through it.
    pub commands: CommandBus,
    /// Composition-root DatabaseHost slot (workspace resolution).
    pub host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
}

/// The single workspace id (this build is single-workspace).
fn default_workspace(host: &Arc<DatabaseHost>) -> Option<String> {
    host.with_connection(|connection| {
        match connection.query_row(crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL, [], |row| {
            row.get::<_, String>(0)
        }) {
            Ok(id) => Ok(Some(id)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(err),
        }
    })
    .map_err(|err| err.to_string())
    .ok()
    .flatten()
}

fn show_banner(banner: &gtk4::Box, banner_label: &Label, text: &str) {
    banner_label.set_text(text);
    banner.set_visible(true);
}

/// Build one citation pill: `[Mx] @author: text…` — clicking publishes
/// `OpenThreadDrawer` and reveals the shell drawer (exact-message jump).
fn citation_pill(
    tag: &str,
    message: &crate::core::shared_services::answer_bridge::CitedMessageLite,
    workspace_id: &str,
    commands: &CommandBus,
) -> Button {
    let button = Button::with_label(&format!(
        "{tag} {}",
        view_model::pill_label(&message.author, &message.text)
    ));
    button.add_css_class("flat");
    let workspace_id = workspace_id.to_string();
    let channel_id = message.channel_id.clone();
    let thread_ts = message.thread_ts.clone();
    let commands = commands.clone();
    button.connect_clicked(move |button| {
        commands.publish(UiCommand::OpenThreadDrawer {
            workspace_id: workspace_id.clone(),
            channel_id: channel_id.clone(),
            thread_ts: thread_ts.clone(),
        });
        let activated = button.activate_action("open-thread-drawer", None);
        eprintln!(
            "[pill-debug] clicked ch={channel_id} thread={thread_ts:?} activated={activated:?}"
        );
    });
    button
}

/// The primary-nav Ask page (PSD 6.2 `Ask` view).
pub fn build_ask_view(state: &Arc<AskState>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(24);
    root.set_margin_bottom(24);
    root.set_margin_start(24);
    root.set_margin_end(24);

    let title = Label::new(Some("Ask"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    root.append(&title);

    // Offline-LLM banner (hidden until the pipeline/stream fails).
    let banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let banner_label = Label::new(None);
    banner_label.set_wrap(true);
    banner_label.set_xalign(0.0);
    banner_label.add_css_class("warning");
    banner.append(&banner_label);
    banner.set_visible(false);
    root.append(&banner);

    // Mode selector: linked toggle row (radio behavior).
    let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    mode_row.add_css_class("linked");
    let mut mode_buttons: Vec<(String, ToggleButton)> = Vec::new();
    for (index, (label, value)) in view_model::mode_options().iter().enumerate() {
        let button = ToggleButton::with_label(label);
        if index == 0 {
            button.set_active(true);
        }
        {
            // The `others` list is built BEFORE pushing this button, so it
            // never contains the activating button itself.
            let others: Vec<ToggleButton> =
                mode_buttons.iter().map(|(_, b)| b.clone()).collect();
            button.connect_toggled(move |this| {
                if this.is_active() {
                    for other in &others {
                        other.set_active(false);
                    }
                }
            });
        }
        mode_buttons.push(((*value).to_string(), button.clone()));
        mode_row.append(&button);
    }
    root.append(&mode_row);

    // Question row: entry + Ask button.
    let question_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let entry = gtk4::SearchEntry::new();
    entry.set_placeholder_text(Some("Ask about your Slack memory…"));
    entry.set_hexpand(true);
    question_row.append(&entry);
    let ask_button = Button::with_label("Ask");
    ask_button.add_css_class("suggested-action");
    question_row.append(&ask_button);
    root.append(&question_row);

    // Scope chip row (rebuilt after each ask).
    let chip_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    chip_row.set_visible(false);
    root.append(&chip_row);

    // Streaming response area: a markup Label re-rendered per delta
    // (headers/bold/code/bullets via the pure backend renderer).
    let scrolled = gtk4::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let response = Label::new(None);
    response.set_wrap(true);
    response.set_xalign(0.0);
    response.set_selectable(true);
    response.set_markup("<i>Answers stream here.</i>");
    scrolled.set_child(Some(&response));
    root.append(&scrolled);

    // Citation pills row (after the answer finalizes).
    let pill_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    root.append(&pill_row);

    // The Ask handler: prepare → stream → verify → pills.
    let view_state = state.clone();
    {
        let entry = entry.clone();
        ask_button.connect_clicked(move |_| {
            let raw = entry.text().trim().to_string();
            if raw.is_empty() {
                return;
            }
            let mode = mode_buttons
                .iter()
                .find(|(_, button)| button.is_active())
                .map(|(value, _)| value.clone())
                .unwrap_or_else(|| "ask".to_string());
            let state = view_state.clone();
            let response = response.clone();
            let pill_row = pill_row.clone();
            let banner = banner.clone();
            let banner_label = banner_label.clone();
            let chip_row = chip_row.clone();
            let entry = entry.clone();
            glib::spawn_future_local(async move {
                banner.set_visible(false);
                while let Some(child) = pill_row.first_child() {
                    pill_row.remove(&child);
                }

                // Prompt preparation through the core answer bridge.
                let Some(prepare) = take_prepare_prompt() else {
                    show_banner(
                        &banner,
                        &banner_label,
                        "Ask is unavailable — the qa pipeline is not running.",
                    );
                    return;
                };
                let Some(host) = state.host_slot.get().cloned() else {
                    show_banner(&banner, &banner_label, "No database attached yet.");
                    return;
                };
                let Some(workspace_id) = default_workspace(&host) else {
                    show_banner(
                        &banner,
                        &banner_label,
                        "Nothing indexed yet — run a sync first.",
                    );
                    return;
                };
                let prompt: PreparedPromptLite = match prepare(&workspace_id, &raw, &mode).await {
                    Ok(prompt) => prompt,
                    Err(err) => {
                        show_banner(&banner, &banner_label, &format!("Ask failed: {err}"));
                        return;
                    }
                };

                // Streaming through the core LLM bridge.
                let Some(stream) = take_stream_answer() else {
                    show_banner(
                        &banner,
                        &banner_label,
                        "No LLM provider connected — configure one in Settings → AI Server.",
                    );
                    return;
                };
                let mut receiver = match stream(&prompt.system, &prompt.user).await {
                    Ok(receiver) => receiver,
                    Err(err) => {
                        show_banner(
                            &banner,
                            &banner_label,
                            &format!(
                                "No LLM provider connected ({err}) — check Settings → AI Server."
                            ),
                        );
                        return;
                    }
                };

                // Streamed Markdown rendering + incremental [Mx] scan.
                let mut scanner = CitationStream::new(prompt.max_tag);
                let mut accumulated = String::new();
                response.set_markup("<i>Thinking…</i>");
                while let Some(event) = receiver.recv().await {
                    match event {
                        LlmStreamEvent::Delta(delta) => {
                            let clean = scanner.feed(&delta);
                            accumulated.push_str(&clean);
                            response.set_markup(&view_model::markdown_to_pango(&accumulated));
                        }
                        LlmStreamEvent::Done { .. } => break,
                    }
                }
                let (tail, invalid) = scanner.finish();
                accumulated.push_str(&tail);
                response.set_markup(&view_model::markdown_to_pango(&accumulated));
                if !invalid.is_empty() {
                    show_banner(
                        &banner,
                        &banner_label,
                        &format!(
                            "⚠ {} invalid citation(s) removed ({}).",
                            invalid.len(),
                            invalid.join(", ")
                        ),
                    );
                }

                // Post-generation finalize (authoritative strip + flag).
                if let Some(finalize) = take_finalize_answer() {
                    let verified = finalize(prompt.max_tag, &accumulated).await;
                    response.set_markup(&view_model::markdown_to_pango(&verified.text));
                }

                // Citation pills → Thread Inspector Drawer (exact message).
                let tags = view_model::extract_citations(&accumulated, prompt.max_tag);
                let tags_len = tags.len();
                for tag in tags {
                    // P1 fix: the transcript tags are bare ("M1"), while
                    // extract_citations yields bracketed ("[M1]") — the
                    // old exact match never hit, so pills never rendered.
                    let bare = tag
                        .trim_start_matches('[')
                        .trim_end_matches(']');
                    if let Some(message) =
                        prompt.messages.iter().find(|message| message.tag == bare)
                    {
                        pill_row.append(&citation_pill(
                            &tag,
                            message,
                            &prompt.workspace_id,
                            &state.commands,
                        ));
                    }
                }
                eprintln!(
                    "[ask-debug] tags={tags_len} pills={} finalize={} messages={}",
                    pill_row.first_child().is_some() as u8,
                    take_finalize_answer().is_some() as u8,
                    prompt.messages.len(),
                );
                pill_row.set_visible(tags_len > 0);

                // Scope chip row refresh for the asked query.
                while let Some(child) = chip_row.first_child() {
                    chip_row.remove(&child);
                }
                for chip in view_model::scope_chips_for(&raw) {
                    let chip_button = Button::with_label(&chip.label);
                    chip_button.add_css_class("flat");
                    if chip.active {
                        chip_button.add_css_class("suggested-action");
                    }
                    let token = chip.token.clone();
                    let entry = entry.clone();
                    chip_button.connect_clicked(move |_| {
                        let next = view_model::apply_scope_chip(&entry.text(), &token);
                        entry.set_text(&next);
                    });
                    chip_row.append(&chip_button);
                }
                chip_row.set_visible(true);
            });
        });
    }
    {
        let ask_button = ask_button.clone();
        entry.connect_activate(move |_| {
            ask_button.emit_clicked();
        });
    }

    root.upcast::<gtk4::Widget>()
}
