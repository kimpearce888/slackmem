//! `llm_providers` — LLM provider hub manager (PSD 6.3, tasks.json `P1-05`).
//!
//! Coordinates the provider subfeatures exclusively through
//! [`shared::LlmProvider`] (PSD 4.1): each provider hands an
//! [`shared::LlmProviderHandle`] to this manager via
//! `FeatureModule::domain_capability` at attach time, and this manager
//!
//! * owns Preferences Tab 1 (`AI Server`) with the "Server App" dropdown
//!   populated dynamically from attached provider subfeatures,
//! * resolves the configured `active_preset` from its own
//!   `[modules."llm_providers"]` config table (PSD 5.2), and
//! * routes `LlmCommand::StreamChat` / `CompleteJson` to the active provider,
//!   running the 2-attempt structured JSON fallback engine
//!   ([`shared::JsonFallbackEngine`], PSD 6.3) with a session-scoped
//!   capability cache.
//!
//! Provider subfeatures themselves arrive with P1-06 (`ollama`) through
//! P1-09 (`custom_openai`); the UI wiring (preset dropdown ↔ URL/API-key
//! rows, Connect & Load Models) lands with P1-09.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use libadwaita as adw;
use tracing::{info, warn};
use tokio::sync::RwLock;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};
use crate::core::shared_services::config::SlackMemConfig;
use crate::core::shared_services::secrets::{InMemorySecretStore, SecretStore, SecretValue};

use crate::features::llm_providers::shared::{
    ChatRequest, ChatStreamChunk, JsonCapabilityCache, JsonExtractionRequest, JsonFallbackEngine,
    LlmError, LlmProvider, LlmProviderHandle,
};

pub use crate::features::llm_providers::shared::{
    ChatMessage, ChatRole, ModelDescriptor, ProviderInfo,
};

/// The LLM provider hub (PSD 4.1 manager).
pub struct LlmProvidersManager {
    children: ManagerCore,
    /// Own `[modules."llm_providers"]` config table handle (PSD 5.2),
    /// captured at `init`.
    config: Arc<RwLock<SlackMemConfig>>,
    /// Session-scoped native-JSON-schema capability cache (PSD 6.3).
    json_capability: JsonCapabilityCache,
    /// Secret Service handle (PSD 5.3) backing the API-key rows; captured
    /// at `init` (bootstrap default: in-memory store).
    secrets: Arc<dyn SecretStore>,
    /// `config.toml` location for persistence; `None` in tests.
    config_path: Option<PathBuf>,
    /// Tokio runtime handle driving async provider calls off the GTK main
    /// loop; `None` only in tests that run helpers inline.
    runtime: Option<tokio::runtime::Handle>,
}

impl LlmProvidersManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
            config: Arc::new(RwLock::new(SlackMemConfig::default())),
            json_capability: Arc::new(Mutex::new(Default::default())),
            secrets: Arc::new(InMemorySecretStore::new()),
            config_path: None,
            runtime: None,
        }
    }

    /// Snapshot of everything the AI Server page needs: the dynamically
    /// populated provider list (PSD 6.3) + captured context handles.
    fn ai_server_ui(&self) -> AiServerUi {
        AiServerUi {
            providers: self
                .provider_handles()
                .iter()
                .map(|provider| {
                    let info = provider.info();
                    ProviderUiInfo {
                        id: info.id,
                        label: info.display_name.to_string(),
                        requires_key: info.requires_api_key,
                        optional_key: info.optional_api_key,
                        key_configured: provider.api_key_configured().unwrap_or(false),
                        default_url: info.default_base_url,
                        handle: Arc::clone(provider),
                    }
                })
                .collect(),
            config: Arc::clone(&self.config),
            secrets: Arc::clone(&self.secrets),
            config_path: self.config_path.clone(),
            runtime: self.runtime.clone(),
        }
    }

    /// Typed provider handles exposed by attached provider subfeatures
    /// (PSD 4.1: coordination strictly via `shared::LlmProvider`).
    pub fn provider_handles(&self) -> Vec<Arc<dyn LlmProvider>> {
        self.children
            .children()
            .iter()
            .filter_map(|child| {
                let capability: Arc<dyn std::any::Any + Send + Sync> =
                    child.domain_capability()?;
                capability
                    .downcast::<LlmProviderHandle>()
                    .ok()
                    .map(|handle| Arc::clone(&handle.0) as Arc<dyn LlmProvider>)
            })
            .collect()
    }

    /// Resolve the active provider from `active_preset` (PSD 5.2 config
    /// sample: `active_preset = "lm_studio"`). A single attached provider is
    /// the implicit default.
    pub async fn resolve_active_provider(&self) -> Result<Arc<dyn LlmProvider>, LlmError> {
        let preset = {
            let config = self.config.read().await;
            config
                .modules
                .get("llm_providers")
                .and_then(|module| module.values.get("active_preset"))
                .and_then(|value| value.as_str())
                .map(str::to_string)
        };

        let providers = self.provider_handles();
        match (preset, providers.len()) {
            (Some(preset), _) => providers
                .into_iter()
                .find(|provider| provider.info().id == preset)
                .ok_or_else(|| LlmError::UnknownProvider(preset)),
            (None, 1) => Ok(providers.into_iter().next().expect("len == 1")),
            (None, _) => Err(LlmError::NoProvider("default".into())),
        }
    }

    /// Route `LlmCommand::CompleteJson` (PSD 4.2): active provider + the
    /// 2-attempt structured JSON fallback engine with the shared session
    /// capability cache.
    pub async fn complete_json(
        &self,
        request: JsonExtractionRequest,
    ) -> Result<serde_json::Value, LlmError> {
        let provider = self.resolve_active_provider().await?;
        let engine = JsonFallbackEngine::new(Arc::clone(&self.json_capability));
        engine.complete(provider.as_ref(), &request).await
    }

    /// Route `LlmCommand::StreamChat` (PSD 4.2): the active provider feeds
    /// the returned channel until the stream ends.
    pub async fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<ChatStreamChunk, LlmError>>, LlmError> {
        let provider = self.resolve_active_provider().await?;
        provider.stream_chat(request).await
    }

    /// Build the AI Server preferences page (PSD 4.3 Tab 1 owner, P1-09
    /// interactive wiring): preset dropdown, auto-filled URL, conditional
    /// API key field, Connect & Load Models with a latency badge, a
    /// searchable model picker, and the Generation rows (Answer Style,
    /// Memory Window, timeout, force-JSON-fallback) persisted to the hub's
    /// own config table (PSD 5.2).
    fn build_preferences_page(ui: AiServerUi) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        page.set_title("AI Server");

        let server_group = adw::PreferencesGroup::new();
        server_group.set_title("Server App");

        let generation_group = adw::PreferencesGroup::new();
        generation_group.set_title("Generation");
        generation_group.set_description(Some(
            "Persisted to [modules.\"llm_providers\"] in config.toml.",
        ));

        if ui.providers.is_empty() {
            let placeholder = adw::ActionRow::builder()
                .title("No provider modules attached")
                .subtitle(
                    "Ollama, LM Studio, Unsloth Studio and custom OpenAI \
                     provider modules arrive with P1-06 … P1-09.",
                )
                .build();
            server_group.add(&placeholder);
            let connect_row = adw::ActionRow::builder()
                .title("Connect & Load Models")
                .subtitle("Attaches a provider module to enable discovery.")
                .build();
            let connect_button = gtk4::Button::with_label("Connect");
            connect_button.set_sensitive(false);
            connect_button
                .set_tooltip_text(Some("No provider modules attached yet"));
            connect_row.add_suffix(&connect_button);
            server_group.add(&connect_row);
            page.add(&server_group);
            page.add(&generation_group);
            return page;
        }

        // ---- Server App combo (dynamic from attached subfeatures) ------
        let labels: Vec<&str> = ui.providers.iter().map(|p| p.label.as_str()).collect();
        let combo = adw::ComboRow::builder()
            .title("Server App")
            .subtitle("Provider module exposing the active preset")
            .model(&gtk4::StringList::new(&labels))
            .selected(ui.initial_selection() as u32)
            .build();
        server_group.add(&combo);

        // ---- Auto-filled URL row (provider default or configured) ------
        let row_url = adw::EntryRow::builder()
            .title("Server URL")
            .text(&ui.initial_url(ui.initial_selection()))
            .build();
        server_group.add(&row_url);

        // ---- Conditional API key row (PSD 6.3 key policies) ------------
        let row_key = adw::PasswordEntryRow::builder().title("API Key").build();
        server_group.add(&row_key);
        // This libadwaita's PasswordEntryRow has no subtitle property, so
        // the required/optional policy lives on a dedicated hint row.
        let key_hint_row = adw::ActionRow::builder().title("API Key Policy").build();
        server_group.add(&key_hint_row);

        // ---- Searchable model picker + discovery latency ---------------
        let picker = adw::ComboRow::builder()
            .title("Model")
            .subtitle("Connect to load models")
            .build();
        server_group.add(&picker);
        let search = gtk4::SearchEntry::builder()
            .placeholder_text("Filter models…")
            .build();
        search.set_visible(false);
        server_group.add(&search);
        let discovered: Rc<std::cell::RefCell<Vec<ModelDescriptor>>> = Default::default();

        let connect_row = adw::ActionRow::builder()
            .title("Connect & Load Models")
            .subtitle("Discovers models and reports round-trip latency")
            .build();
        let connect_button = gtk4::Button::with_label("Connect");
        connect_button.add_css_class("suggested-action");
        connect_row.add_suffix(&connect_button);
        server_group.add(&connect_row);
        page.add(&server_group);

        /// Put the API-key policy on the hint row's subtitle (ActionRow
        /// has a real subtitle property; PasswordEntryRow does not).
        fn key_hint_row_set_policy(hint: &adw::ActionRow, required: bool, optional: bool) {
            if required {
                hint.set_subtitle("Required — the provider refuses requests without it.");
            } else if optional {
                hint.set_subtitle("Optional Bearer token.");
            } else {
                hint.set_subtitle("No API key needed for this preset.");
            }
        }

        /// Mirror per-provider state onto the URL/key rows.
        fn apply_provider_state(
            ui: &AiServerUi,
            index: usize,
            row_url: &adw::EntryRow,
            row_key: &adw::PasswordEntryRow,
            key_hint: &adw::ActionRow,
        ) {
            let Some(provider) = ui.providers.get(index) else {
                return;
            };
            row_url.set_text(&ui.initial_url(index));
            row_key.set_visible(provider.requires_key || provider.optional_key);
            key_hint_row_set_policy(key_hint, provider.requires_key, provider.optional_key);
        }

        apply_provider_state(&ui, ui.initial_selection(), &row_url, &row_key, &key_hint_row);

        // Preset change: refresh rows + persist active_preset (PSD 5.2).
        // P1-2 bind race: the DropDown re-emits selected_notify during
        // page construction/map with a stale index (0 → custom_openai),
        // and the handler persisted it over the configured preset — the
        // extraction worker then silently skipped every scan tick. The
        // page is rebuilt on every open and its builder sets
        // .selected(initial) BEFORE this deferred connect, so
        // construction-time notifications are dropped and only
        // user-driven selections after the page settles persist.
        {
            let ui = ui.clone();
            let row_url = row_url.clone();
            let row_key = row_key.clone();
            let key_hint_row = key_hint_row.clone();
            let combo_for_handler = combo.clone();
            gtk4::glib::idle_add_local_once(move || {
                combo_for_handler.connect_selected_notify(move |combo| {
                    let index = combo.selected() as usize;
                    apply_provider_state(&ui, index, &row_url, &row_key, &key_hint_row);
                    let ui = ui.clone();
                    let preset = ui.providers.get(index).map(|p| p.id.to_string());
                    gtk4::glib::spawn_future_local(async move {
                        if let Some(preset) = preset
                            && let Err(err) = ui
                                .persist_hub_values(&[("active_preset", toml::Value::String(preset))])
                                .await
                        {
                            warn!(module = "llm_providers", error = %err, "active_preset persist failed");
                        }
                    });
                });
            });
        }

        // URL edit (Enter/apply): persist the provider-owned base_url.
        {
            let ui = ui.clone();
            let combo = combo.clone();
            row_url.connect_apply(move |row| {
                let ui = ui.clone();
                let provider_id = ui
                    .providers
                    .get(combo.selected() as usize)
                    .map(|p| p.id.to_string());
                let text = row.text().to_string();
                let value = if text.trim().is_empty() { None } else { Some(text) };
                gtk4::glib::spawn_future_local(async move {
                    if let Some(provider_id) = provider_id
                        && let Err(err) = ui
                            .persist_provider_value(&provider_id, "base_url", value)
                            .await
                    {
                        warn!(module = "llm_providers", error = %err, "base_url persist failed");
                    }
                });
            });
        }

        // Key edit (Enter/apply): store or clear the Secret Service entry.
        {
            let ui = ui.clone();
            let combo = combo.clone();
            row_key.connect_apply(move |row| {
                let ui = ui.clone();
                let provider_id = ui
                    .providers
                    .get(combo.selected() as usize)
                    .map(|p| p.id.to_string());
                let text = row.text().to_string();
                let token = if text.trim().is_empty() { None } else { Some(text) };
                gtk4::glib::spawn_future_local(async move {
                    if let Some(provider_id) = provider_id
                        && let Err(err) = ui.store_api_key(&provider_id, token).await
                    {
                        warn!(module = "llm_providers", error = %err, "API key store failed");
                    }
                });
            });
        }

        // Connect & Load Models: real discovery + latency badge (PSD 6.3).
        {
            let ui = ui.clone();
            let combo = combo.clone();
            let picker = picker.clone();
            let search = search.clone();
            let discovered = Rc::clone(&discovered);
            connect_button.connect_clicked(move |_| {
                let ui = ui.clone();
                let combo = combo.clone();
                let picker = picker.clone();
                let search = search.clone();
                let discovered = Rc::clone(&discovered);
                let provider_id = ui
                    .providers
                    .get(combo.selected() as usize)
                    .map(|p| p.id.to_string());
                gtk4::glib::spawn_future_local(async move {
                    let Some(provider_id) = provider_id else { return };
                    match ui.connect_and_discover(&provider_id).await {
                        Ok(outcome) => {
                            *discovered.borrow_mut() = outcome.models.clone();
                            let names: Vec<&str> = outcome
                                .models
                                .iter()
                                .map(|model| model.display_name.as_str())
                                .collect();
                            picker.set_model(Some(&gtk4::StringList::new(&names)));
                            picker.set_selected(0);
                            picker.set_subtitle(&format!(
                                "{} models · {} ms",
                                outcome.models.len(),
                                outcome.latency_ms
                            ));
                            // The filter entry only earns its row when the
                            // list is long enough to need it.
                            search.set_visible(outcome.models.len() > 5);
                        }
                        Err(err) => {
                            picker.set_subtitle(&format!("Discovery failed: {err}"));
                        }
                    }
                });
            });
        }

        // Searchable model picker: filter on the query, keep selection sane.
        {
            let picker = picker.clone();
            let discovered = Rc::clone(&discovered);
            search.connect_search_changed(move |entry| {
                let query = entry.text().to_lowercase();
                let names: Vec<String> = discovered
                    .borrow()
                    .iter()
                    .filter(|model| {
                        query.is_empty()
                            || model.display_name.to_lowercase().contains(&query)
                            || model.id.to_lowercase().contains(&query)
                    })
                    .map(|model| model.display_name.clone())
                    .collect();
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                picker.set_model(Some(&gtk4::StringList::new(&refs)));
                picker.set_selected(0);
            });
        }

        // Persist the chosen model for the hub router (active_model).
        {
            let ui = ui.clone();
            let discovered = Rc::clone(&discovered);
            picker.connect_selected_notify(move |picker| {
                let ui = ui.clone();
                let discovered = Rc::clone(&discovered);
                let index = picker.selected() as usize;
                gtk4::glib::spawn_future_local(async move {
                    let model = discovered.borrow().get(index).map(|m| m.id.clone());
                    if let Some(model) = model
                        && let Err(err) = ui
                            .persist_hub_values(&[("active_model", toml::Value::String(model))])
                            .await
                    {
                        warn!(module = "llm_providers", error = %err, "active_model persist failed");
                    }
                });
            });
        }

        // ---- Generation group (interactive, PSD 5.2 sample keys) -------
        let answer_combo = adw::ComboRow::builder()
            .title("Answer Style")
            .model(&gtk4::StringList::new(&ANSWER_STYLES))
            .selected(ui.initial_choice("answer_style", &ANSWER_STYLES, 1) as u32)
            .build();
        {
            let ui = ui.clone();
            answer_combo.connect_selected_notify(move |combo| {
                let ui = ui.clone();
                let value = ANSWER_STYLES[combo.selected() as usize].to_string();
                gtk4::glib::spawn_future_local(async move {
                    if let Err(err) = ui
                        .persist_hub_values(&[("answer_style", toml::Value::String(value))])
                        .await
                    {
                        warn!(module = "llm_providers", error = %err, "answer_style persist failed");
                    }
                });
            });
        }
        generation_group.add(&answer_combo);

        let memory_combo = adw::ComboRow::builder()
            .title("Memory Window")
            .model(&gtk4::StringList::new(&MEMORY_WINDOWS))
            .selected(ui.initial_choice("memory_window", &MEMORY_WINDOWS, 1) as u32)
            .build();
        {
            let ui = ui.clone();
            memory_combo.connect_selected_notify(move |combo| {
                let ui = ui.clone();
                let value = MEMORY_WINDOWS[combo.selected() as usize].to_string();
                gtk4::glib::spawn_future_local(async move {
                    if let Err(err) = ui
                        .persist_hub_values(&[("memory_window", toml::Value::String(value))])
                        .await
                    {
                        warn!(module = "llm_providers", error = %err, "memory_window persist failed");
                    }
                });
            });
        }
        generation_group.add(&memory_combo);

        let timeout_spin = adw::SpinRow::with_range(10.0, 600.0, 10.0);
        timeout_spin.set_title("Request timeout (s)");
        timeout_spin.set_value(ui.initial_int("request_timeout_secs", 120) as f64);
        {
            let ui = ui.clone();
            timeout_spin.connect_changed(move |spin| {
                let ui = ui.clone();
                let value = spin.value() as i64;
                gtk4::glib::spawn_future_local(async move {
                    if let Err(err) = ui
                        .persist_hub_values(&[("request_timeout_secs", toml::Value::Integer(value))])
                        .await
                    {
                        warn!(module = "llm_providers", error = %err, "timeout persist failed");
                    }
                });
            });
        }
        generation_group.add(&timeout_spin);

        let force_switch = adw::SwitchRow::builder()
            .title("Force JSON fallback")
            .active(ui.initial_bool("force_json_fallback", false))
            .build();
        {
            let ui = ui.clone();
            force_switch.connect_active_notify(move |switch| {
                let ui = ui.clone();
                let value = switch.is_active();
                gtk4::glib::spawn_future_local(async move {
                    if let Err(err) = ui
                        .persist_hub_values(&[("force_json_fallback", toml::Value::Boolean(value))])
                        .await
                    {
                        warn!(module = "llm_providers", error = %err, "force_json_fallback persist failed");
                    }
                });
            });
        }
        generation_group.add(&force_switch);

        page.add(&generation_group);
        page
    }
}

/// Answer-style choices (PSD 6.3 Answer Style rows).
const ANSWER_STYLES: [&str; 3] = ["strict_brief", "balanced", "deep_reasoning"];

/// Memory-window choices (PSD 6.3 Memory Window rows; Ollama snaps these
/// onto its num_ctx ladder).
const MEMORY_WINDOWS: [&str; 3] = ["small_8k", "medium_16k", "large_32k"];

/// One attached provider as seen by the AI Server page: identity, key
/// policy (PSD 6.3 conditional API key field), current key state, and the
/// typed handle behind "Connect & Load Models".
#[derive(Clone)]
struct ProviderUiInfo {
    id: &'static str,
    label: String,
    requires_key: bool,
    optional_key: bool,
    // Read back by the preferences UI in upcoming provider-status work;
    // written today so the connect flow can branch on it (clippy dead_code
    // exempted with this rationale, see E2E_QA_REPORT.md).
    #[allow(dead_code)]
    key_configured: bool,
    default_url: &'static str,
    handle: Arc<dyn LlmProvider>,
}

/// Captured state behind the AI Server preferences page. Cloneable into
/// GTK closures; every async helper is headless-testable (PSD 4.3 +
/// PSD 5.2 persistence + PSD 5.3 secrets).
#[derive(Clone)]
struct AiServerUi {
    providers: Vec<ProviderUiInfo>,
    config: Arc<RwLock<SlackMemConfig>>,
    secrets: Arc<dyn SecretStore>,
    config_path: Option<PathBuf>,
    runtime: Option<tokio::runtime::Handle>,
}

/// Discovery outcome: models + round-trip latency for the badge.
#[derive(Debug)]
struct DiscoveryOutcome {
    models: Vec<ModelDescriptor>,
    latency_ms: u128,
}

impl AiServerUi {
    /// Non-blocking config read (GUI thread; the write lock is only held
    /// during lifecycle/persist moments).
    fn hub_value(&self, key: &str) -> Option<toml::Value> {
        Some(
            self.config
                .try_read()
                .ok()?
                .modules
                .get("llm_providers")?
                .values
                .get(key)?
                .clone(),
        )
    }

    /// Selected provider index from `active_preset` (first provider when
    /// unset).
    fn initial_selection(&self) -> usize {
        let preset = self
            .hub_value("active_preset")
            .and_then(|value| value.as_str().map(String::from));
        self.providers
            .iter()
            .position(|provider| Some(provider.id) == preset.as_deref())
            .unwrap_or(0)
    }

    /// Auto-filled URL: configured override or the provider default.
    fn initial_url(&self, index: usize) -> String {
        let Some(provider) = self.providers.get(index) else {
            return String::new();
        };
        self.config
            .try_read()
            .ok()
            .and_then(|config| {
                config
                    .modules
                    .get(&format!("llm_providers.{}", provider.id))?
                    .values
                    .get("base_url")?
                    .as_str()
                    .map(String::from)
            })
            .unwrap_or_else(|| provider.default_url.to_string())
    }

    /// Selected index for a choice row from config (fallback index when
    /// unset or unknown).
    fn initial_choice(&self, key: &str, choices: &[&str], fallback: usize) -> usize {
        self.hub_value(key)
            .and_then(|value| value.as_str().map(String::from))
            .and_then(|value| choices.iter().position(|choice| *choice == value))
            .unwrap_or(fallback)
    }

    fn initial_int(&self, key: &str, fallback: i64) -> i64 {
        self.hub_value(key)
            .and_then(|value| value.as_integer())
            .unwrap_or(fallback)
    }

    fn initial_bool(&self, key: &str, fallback: bool) -> bool {
        self.hub_value(key)
            .and_then(|value| value.as_bool())
            .unwrap_or(fallback)
    }

    /// Update the in-memory config (PSD 5.2) and persist config.toml when a
    /// path is known. Atomic-save (PSD 5.2) happens outside the lock.
    async fn persist_values(
        &self,
        module_id: &str,
        updates: &[(&str, toml::Value)],
    ) -> Result<(), String> {
        let snapshot = {
            let mut config = self.config.write().await;
            let module = config.modules.entry(module_id.to_string()).or_default();
            for (key, value) in updates {
                module.values.insert((*key).to_string(), value.clone());
            }
            config.clone()
        };
        if let Some(path) = &self.config_path {
            snapshot.save(path).map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    async fn persist_hub_values(&self, updates: &[(&str, toml::Value)]) -> Result<(), String> {
        self.persist_values("llm_providers", updates).await
    }

    /// Persist a provider-owned value; `None` removes the key.
    async fn persist_provider_value(
        &self,
        provider_id: &str,
        key: &str,
        value: Option<String>,
    ) -> Result<(), String> {
        let module_id = format!("llm_providers.{provider_id}");
        match value {
            Some(value) => {
                self.persist_values(
                    &module_id,
                    &[(key, toml::Value::String(value))],
                )
                .await
            }
            None => {
                let snapshot = {
                    let mut config = self.config.write().await;
                    if let Some(module) = config.modules.get_mut(&module_id) {
                        module.values.remove(key);
                    }
                    config.clone()
                };
                if let Some(path) = &self.config_path {
                    snapshot.save(path).map_err(|err| err.to_string())?;
                }
                Ok(())
            }
        }
    }

    /// Store or clear the provider's Secret Service key (PSD 5.3). Async
    /// work runs on the captured tokio runtime when available (oo7 needs a
    /// reactor); otherwise inline on the caller's executor (tests).
    async fn store_api_key(
        &self,
        provider_id: &str,
        token: Option<String>,
    ) -> Result<(), String> {
        let key = format!("llm_api_key:{provider_id}");
        let secrets = Arc::clone(&self.secrets);
        let operation = async move {
            match token {
                Some(token) => secrets.set(&key, SecretValue::new(token)).await,
                None => secrets.delete(&key).await,
            }
        };
        let result = if let Some(runtime) = &self.runtime {
            runtime
                .spawn(operation)
                .await
                .map_err(|err| format!("key task join failed: {err}"))?
        } else {
            operation.await
        };
        result.map_err(|err| err.to_string())
    }

    /// "Connect & Load Models": discover models on the selected provider
    /// and report round-trip latency (PSD 6.3). The HTTP hop runs on the
    /// captured runtime so the GTK main loop never blocks.
    async fn connect_and_discover(&self, provider_id: &str) -> Result<DiscoveryOutcome, String> {
        let handle = self
            .providers
            .iter()
            .find(|provider| provider.id == provider_id)
            .ok_or_else(|| format!("unknown provider `{provider_id}`"))?
            .handle
            .clone();
        let start = std::time::Instant::now();
        let models = if let Some(runtime) = &self.runtime {
            runtime
                .spawn(async move { handle.discover_models().await })
                .await
                .map_err(|err| format!("discovery task join failed: {err}"))?
        } else {
            handle.discover_models().await
        };
        Ok(DiscoveryOutcome {
            models: models.map_err(|err| err.to_string())?,
            latency_ms: start.elapsed().as_millis(),
        })
    }
}

#[async_trait::async_trait]
impl FeatureModule for LlmProvidersManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_LLM_PROVIDERS
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    fn register_ui(&self, slots: &mut UiSlotRegistry) {
        let ui_state = self.ai_server_ui();
        slots.register(UiSlotContribution::live(
            UiSlot::PreferencesPage,
            self.manifest().id,
            "AI Server",
            None,
            Rc::new(move || {
                Self::build_preferences_page(ui_state.clone()).upcast::<gtk4::Widget>()
            }),
        ));
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.config = Arc::clone(&ctx.config);
        self.secrets = Arc::clone(&ctx.secrets);
        self.config_path = ctx.config_path.clone();
        // Called inside the runtime's block_on: capture the handle so the
        // AI Server page can drive async provider work off the GTK loop.
        self.runtime = tokio::runtime::Handle::try_current().ok();
        info!(
            module = self.manifest().id,
            providers = self.provider_handles().len(),
            runtime_available = self.runtime.is_some(),
            "LLM provider hub initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // PSD 4.1 down-flow: publish the active provider's streaming chat
        // through the CORE llm bridge so the qa Ask View streams answers
        // with NO cross-feature code imports. Resolution happens here (a
        // failure or missing provider publishes a failing closure — the
        // Ask View shows its offline banner, never a panic).
        let provider = match self.resolve_active_provider().await {
            Ok(provider) => Some(provider),
            Err(err) => {
                warn!(
                    module = self.manifest().id,
                    error = %err,
                    "no active LLM provider — Ask View will show its offline banner"
                );
                None
            }
        };
        let stream: crate::core::shared_services::llm_bridge::StreamAnswerFn = Arc::new(
            move |system: &str, user: &str| {
                let provider = provider.clone();
                let system = system.to_string();
                let user = user.to_string();
                Box::pin(async move {
                    let provider =
                        provider.ok_or_else(|| "no LLM provider connected".to_string())?;
                    // Model discovery at ask time (the model list is the
                    // server's live state, not a start-time snapshot).
                    let models = provider
                        .discover_models()
                        .await
                        .map_err(|err| err.to_string())?;
                    let model_id = models
                        .first()
                        .map(|model| model.id.clone())
                        .ok_or_else(|| "provider exposes no models".to_string())?;
                    let request = ChatRequest {
                        model_id,
                        messages: vec![
                            ChatMessage::new(ChatRole::System, system),
                            ChatMessage::new(ChatRole::User, user),
                        ],
                        temperature: None,
                        max_tokens: None,
                        context_window: None,
                        json_schema: None,
                    };
                    let raw = provider.stream_chat(request).await.map_err(|err| err.to_string())?;
                    let (tx, rx) = tokio::sync::mpsc::channel::<
                        crate::core::shared_services::llm_bridge::LlmStreamEvent,
                    >(64);
                    tokio::spawn(async move {
                        let mut raw = raw;
                        while let Some(chunk) = raw.recv().await {
                            let event = match chunk {
                                Ok(ChatStreamChunk::Delta { text }) => {
                                    crate::core::shared_services::llm_bridge::LlmStreamEvent::Delta(text)
                                }
                                Ok(ChatStreamChunk::Done { finish_reason }) => {
                                    crate::core::shared_services::llm_bridge::LlmStreamEvent::Done { finish_reason }
                                }
                                Err(err) => {
                                    tracing::warn!(error = %err, "LLM stream error — closing stream");
                                    break;
                                }
                            };
                            if tx.send(event).await.is_err() {
                                break; // view dropped the receiver
                            }
                        }
                    });
                    Ok(rx)
                })
            },
        );
        crate::core::shared_services::llm_bridge::publish_stream_answer(stream);
        info!(module = self.manifest().id, "LLM provider hub started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "LLM provider hub stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "LLM provider hub toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for LlmProvidersManager {
    fn attach_child(&mut self, child: Box<dyn FeatureModule>) -> Result<(), ModuleError> {
        self.children.attach(child)
    }

    fn children(&self) -> &[Box<dyn FeatureModule>] {
        self.children.children()
    }

    fn children_mut(&mut self) -> &mut [Box<dyn FeatureModule>] {
        self.children.children_mut()
    }

    fn active_children_with_capability(&self, cap: &str) -> Vec<&dyn FeatureModule> {
        self.children.active_children_with_capability(cap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::gui_shell::ShellPlan;
    use crate::core::module_registry::DomainCapability;
    use crate::core::communication::EventBus;
    use crate::core::module_registry::ModuleManifest;
    use crate::core::shared_services::paths::{AppPaths, MockEnv};
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-llm-providers-test-{}-{n}",
            std::process::id()
        ))
    }

    async fn test_context(active_preset: Option<&str>) -> ModuleContext {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let paths = Arc::new(AppPaths::resolve_from(&env).expect("paths resolve"));
        paths.ensure_created().expect("paths created");

        let mut config = SlackMemConfig::default();
        if let Some(preset) = active_preset {
            let mut values = toml::Table::new();
            values.insert("active_preset".into(), toml::Value::String(preset.into()));
            config.modules.insert(
                "llm_providers".into(),
                crate::core::shared_services::config::ModuleConfig {
                    enabled: Some(true),
                    values,
                },
            );
        }

        ModuleContext {
            paths,
            config: Arc::new(RwLock::new(config)),
            secrets: Arc::new(InMemorySecretStore::new()),
            events: EventBus::default(),
            commands: crate::core::communication::CommandBus::default(),
            config_path: None,
            database_host_slot: Default::default(),
        }
    }

    #[test]
    fn manifest_matches_generated_static() {
        let manager = LlmProvidersManager::new();
        assert_eq!(manager.manifest().id, "llm_providers");
        assert_eq!(manager.manifest().entry_struct, "LlmProvidersManager");
        assert!(manager.manifest().ui_slots.contains(&"preferences.page"));
    }

    #[test]
    fn generated_tree_contains_hub_and_retired_placeholder_is_gone() {
        let registry = crate::build_module_tree();
        let ids: Vec<&str> = registry.walk().iter().map(|m| m.manifest().id).collect();

        assert!(
            ids.contains(&"llm_providers"),
            "the hub must be discovered by build.rs"
        );
        assert!(
            !ids.contains(&"settings.ai_server"),
            "the settings.ai_server placeholder is retired (build_enabled=false) \
             once llm_providers owns Preferences Tab 1 (PSD 4.3/6.3)"
        );
    }

    #[tokio::test]
    async fn ledger_carries_four_preference_tabs_with_real_ai_server() {
        let ctx = test_context(None).await;
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        registry.start_all(&ctx).await.expect("modules start");

        let ledger = registry.collect_ui_slots(&ctx).await;
        let plan = ShellPlan::build(&ledger);

        let titles: Vec<&str> = plan
            .preference_pages
            .iter()
            .map(|page| page.title.as_str())
            .collect();
        assert_eq!(
            titles,
            vec!["Slack Sync", "AI Server", "Intelligence", "Storage & Privacy"],
            "llm_providers now owns the real AI Server tab"
        );
        // P2-07: Tab 2's page key sorts first (root ID order); the hub's
        // AI Server page is the SECOND entry and still owned here.
        assert_eq!(
            plan.preference_pages[0].module_id, "collection",
            "Tab 2 owner is collection (PSD 4.3/6.1, P2-07)"
        );
        assert_eq!(
            plan.preference_pages[1].module_id, "llm_providers",
            "Tab 1 owner is the hub, not the retired settings placeholder"
        );

        registry.stop_all().await;
    }

    #[tokio::test]
    async fn routing_without_providers_reports_no_provider() {
        let ctx = test_context(Some("ollama")).await;
        let mut manager = LlmProvidersManager::new();
        manager.init(&ctx).await.expect("init");

        // `expect_err` would require `Arc<dyn LlmProvider>: Debug`, so match.
        let err = match manager.resolve_active_provider().await {
            Err(err) => err,
            Ok(_) => panic!("expected UnknownProvider without attached providers"),
        };
        assert!(matches!(err, LlmError::UnknownProvider(preset) if preset == "ollama"));

        let request = JsonExtractionRequest {
            chat: ChatRequest {
                model_id: "m".into(),
                messages: vec![ChatMessage::new(ChatRole::User, "hi")],
                temperature: None,
                max_tokens: None,
                context_window: None,
                json_schema: None,
            },
            schema: serde_json::json!({"type": "object"}),
        };
        assert!(manager.complete_json(request).await.is_err());
    }

    // ---- Mock provider subfeature ------------------------------------------

    /// Fake provider state implementing [`LlmProvider`] with scripted
    /// answers per attempt kind.
    struct FakeProvider {
        info: ProviderInfo,
        native_calls: Mutex<usize>,
        plain_calls: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl LlmProvider for FakeProvider {
        fn info(&self) -> &ProviderInfo {
            &self.info
        }

        async fn discover_models(&self) -> Result<Vec<ModelDescriptor>, LlmError> {
            Ok(Vec::new())
        }

        async fn complete(&self, request: &ChatRequest) -> Result<String, LlmError> {
            if request.json_schema.is_some() {
                *self.native_calls.lock().unwrap() += 1;
                // Pretend the provider ignores the schema and chats instead.
                Ok("I am a chatty model without schema support.".to_string())
            } else {
                *self.plain_calls.lock().unwrap() += 1;
                Ok("{\"extracted\": true}".to_string())
            }
        }

        async fn stream_chat(
            &self,
            _request: ChatRequest,
        ) -> Result<tokio::sync::mpsc::Receiver<Result<ChatStreamChunk, LlmError>>, LlmError>
        {
            Err(LlmError::NoProvider("fake".into()))
        }
    }

    /// Fake subfeature module handing the manager an `LlmProviderHandle`
    /// via the PSD 4.1 domain-capability mechanism.
    struct FakeProviderModule {
        manifest: &'static ModuleManifest,
        provider: Arc<FakeProvider>,
    }

    impl FakeProviderModule {
        fn new() -> Self {
            let manifest: &'static ModuleManifest = Box::leak(Box::new(ModuleManifest {
                id: "llm_providers.fake",
                name: "Fake Provider",
                version: "1.0.0",
                kind: crate::core::module_registry::ModuleKind::Subfeature,
                parent: Some("llm_providers"),
                entry_struct: "FakeProviderModule",
                build_enabled: true,
                runtime_enabled_by_default: true,
                removable: true,
                mandatory_deps: &["llm_providers"],
                optional_deps: &[],
                provides: &["llm_provider:fake"],
                ui_slots: &[],
            }));
            Self {
                manifest,
                provider: Arc::new(FakeProvider {
                    info: ProviderInfo {
                        id: "fake",
                        display_name: "Fake Provider",
                        default_base_url: "http://127.0.0.1:1",
                        requires_api_key: false,
                        optional_api_key: false,
                        native_json_schema_hint: false,
                    },
                    native_calls: Mutex::new(0),
                    plain_calls: Mutex::new(0),
                }),
            }
        }

    }

    #[async_trait::async_trait]
    impl FeatureModule for FakeProviderModule {
        fn manifest(&self) -> &'static ModuleManifest {
            self.manifest
        }

        async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
            Ok(())
        }

        async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
            Ok(())
        }

        async fn stop(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }

        async fn set_enabled(
            &mut self,
            _enabled: bool,
            _ctx: &ModuleContext,
        ) -> Result<(), ModuleError> {
            Ok(())
        }

        fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
            Some(Arc::new(LlmProviderHandle(Arc::clone(
                &self.provider,
            ) as Arc<dyn LlmProvider>)))
        }
    }

    #[tokio::test]
    async fn provider_handle_surfaces_and_routes_complete_json() {
        let ctx = test_context(Some("fake")).await;
        let mut manager = LlmProvidersManager::new();
        let fake_module = FakeProviderModule::new();
        manager
            .attach_child(Box::new(fake_module))
            .expect("attach fake provider");
        manager.init(&ctx).await.expect("init");

        let provider = manager.resolve_active_provider().await.expect("resolved");
        assert_eq!(provider.info().id, "fake");

        let request = JsonExtractionRequest {
            chat: ChatRequest {
                model_id: "m".into(),
                messages: vec![ChatMessage::new(ChatRole::User, "extract")],
                temperature: None,
                max_tokens: None,
                context_window: None,
                json_schema: None,
            },
            schema: serde_json::json!({"type": "object"}),
        };
        let value = manager.complete_json(request).await.expect("routed");
        assert_eq!(value, serde_json::json!({"extracted": true}));

        // The engine used both attempts (native answer was non-JSON) and the
        // session cache now marks the provider as unsupported.
        assert_eq!(
            manager.json_capability.lock().unwrap().get("fake"),
            Some(&crate::features::llm_providers::shared::JsonSchemaCapability::NativeUnsupported)
        );
    }

    #[tokio::test]
    async fn ai_server_ui_initial_state_comes_from_config() {
        let ctx = test_context(Some("fake")).await;
        let mut manager = LlmProvidersManager::new();
        let fake_module = FakeProviderModule::new();
        manager
            .attach_child(Box::new(fake_module))
            .expect("attach fake provider");
        manager.init(&ctx).await.expect("init");

        let ui = manager.ai_server_ui();
        assert_eq!(ui.providers.len(), 1);
        assert_eq!(ui.providers[0].id, "fake");
        assert_eq!(ui.initial_selection(), 0, "active_preset=fake selects it");
        assert_eq!(
            ui.initial_url(0),
            "http://127.0.0.1:1",
            "provider default auto-fills the URL row"
        );
        assert_eq!(
            ui.initial_choice("answer_style", &ANSWER_STYLES, 1),
            1,
            "balanced fallback"
        );
    }

    #[tokio::test]
    async fn persist_helpers_write_config_file_and_secrets() {
        use crate::core::shared_services::config::SlackMemConfig;

        let root = unique_root();
        std::fs::create_dir_all(&root).expect("root dir");
        let config_path = root.join("config.toml");

        let ui = AiServerUi {
            providers: Vec::new(),
            config: Arc::new(RwLock::new(SlackMemConfig::default())),
            secrets: Arc::new(InMemorySecretStore::new()),
            config_path: Some(config_path.clone()),
            runtime: None,
        };

        // Hub values (PSD 5.2 sample keys) persist and reload from disk.
        ui.persist_hub_values(&[
            ("active_preset", toml::Value::String("fake".into())),
            ("answer_style", toml::Value::String("deep_reasoning".into())),
            ("memory_window", toml::Value::String("large_32k".into())),
            ("request_timeout_secs", toml::Value::Integer(300)),
            ("force_json_fallback", toml::Value::Boolean(true)),
        ])
        .await
        .expect("hub persist");
        let reloaded = SlackMemConfig::load(&config_path).expect("reload");
        let hub = &reloaded.modules["llm_providers"];
        assert_eq!(hub.values["active_preset"].as_str(), Some("fake"));
        assert_eq!(hub.values["answer_style"].as_str(), Some("deep_reasoning"));
        assert_eq!(hub.values["memory_window"].as_str(), Some("large_32k"));
        assert_eq!(hub.values["request_timeout_secs"].as_integer(), Some(300));
        assert_eq!(hub.values["force_json_fallback"].as_bool(), Some(true));

        // Provider-owned URL persists; clearing removes the key.
        ui.persist_provider_value("fake", "base_url", Some("http://192.168.1.20:8000".into()))
            .await
            .expect("provider persist");
        let reloaded = SlackMemConfig::load(&config_path).expect("reload");
        assert_eq!(
            reloaded.modules["llm_providers.fake"].values["base_url"].as_str(),
            Some("http://192.168.1.20:8000")
        );
        ui.persist_provider_value("fake", "base_url", None)
            .await
            .expect("provider clear");
        let reloaded = SlackMemConfig::load(&config_path).expect("reload");
        assert!(
            reloaded.modules["llm_providers.fake"].values.get("base_url").is_none(),
            "cleared URL keys are removed from the provider table"
        );

        // API keys flow through the Secret Service (PSD 5.3); an empty
        // entry deletes rather than stores an empty secret. (The trait is
        // already in scope via the struct field import.)
        ui.store_api_key("fake", Some("sk-test".into()))
            .await
            .expect("key store");
        assert!(
            ui.secrets.get("llm_api_key:fake").await.unwrap().is_some()
        );
        ui.store_api_key("fake", None).await.expect("key clear");
        assert!(ui.secrets.get("llm_api_key:fake").await.unwrap().is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn connect_and_discover_reports_latency_and_unknown_provider() {
        let ctx = test_context(None).await;
        let mut manager = LlmProvidersManager::new();
        let fake_module = FakeProviderModule::new();
        manager
            .attach_child(Box::new(fake_module))
            .expect("attach fake provider");
        manager.init(&ctx).await.expect("init");
        let ui = manager.ai_server_ui();

        let outcome = ui.connect_and_discover("fake").await.expect("discovery");
        assert_eq!(outcome.models.len(), 0, "fake provider discovers nothing");
        // Latency is measured around the (inline, runtime-less) call.
        assert!(outcome.latency_ms < 60_000);

        let err = ui
            .connect_and_discover("ghost")
            .await
            .expect_err("unknown provider");
        assert!(err.contains("unknown provider `ghost`"));
    }
}
