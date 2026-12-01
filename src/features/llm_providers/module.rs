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

use std::sync::{Arc, Mutex};

use adw::prelude::*;
use libadwaita as adw;
use tracing::info;
use tokio::sync::RwLock;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution, UiSlotRegistry};
use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};
use crate::core::shared_services::config::SlackMemConfig;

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
}

impl LlmProvidersManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
            config: Arc::new(RwLock::new(SlackMemConfig::default())),
            json_capability: Arc::new(Mutex::new(Default::default())),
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

    /// Build the AI Server preferences page (PSD 4.3 Tab 1 owner).
    ///
    /// Read-only at P1-05: the Server App dropdown lists attached provider
    /// subfeatures, the Generation group mirrors the current config table,
    /// and the interactive wiring (URL/API-key rows, Connect & Load Models
    /// discovery, searchable model picker) arrives with P1-09.
    fn build_preferences_page(
        providers: &[(String, bool)],
        config: &Arc<RwLock<SlackMemConfig>>,
    ) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        page.set_title("AI Server");

        // ---- Server App group ------------------------------------------
        let server_group = adw::PreferencesGroup::new();
        server_group.set_title("Server App");

        if providers.is_empty() {
            let placeholder = adw::ActionRow::builder()
                .title("No provider modules attached")
                .subtitle(
                    "Ollama, LM Studio, Unsloth Studio and custom OpenAI \
                     provider modules arrive with P1-06 … P1-09.",
                )
                .build();
            server_group.add(&placeholder);
        } else {
            let labels: Vec<&str> = providers
                .iter()
                .map(|(label, _)| label.as_str())
                .collect();
            let combo = adw::ComboRow::builder()
                .title("Server App")
                .subtitle("Provider module exposing the active preset")
                .model(&gtk4::StringList::new(&labels))
                .build();
            server_group.add(&combo);
        }

        let connect_row = adw::ActionRow::builder()
            .title("Connect & Load Models")
            .subtitle(if providers.is_empty() {
                "Attaches a provider module to enable discovery."
            } else {
                "Model discovery wiring lands with P1-09."
            })
            .build();
        let connect_button = gtk4::Button::with_label("Connect");
        connect_button.set_sensitive(!providers.is_empty());
        if providers.is_empty() {
            connect_button.set_tooltip_text(Some("No provider modules attached yet"));
        }
        connect_row.add_suffix(&connect_button);
        server_group.add(&connect_row);
        page.add(&server_group);

        // ---- Generation group (current config, PSD 5.2 sample keys) -----
        let generation_group = adw::PreferencesGroup::new();
        generation_group.set_title("Generation");
        let config = Arc::clone(config);
        generation_group.set_description(Some(
            "Mirrors [modules.\"llm_providers\"] in config.toml; editing \
             controls arrive with P1-09.",
        ));
        if let Ok(summary) = config.try_read().map(|config| generation_summary(&config)) {
            for (title, value) in summary {
                let row = adw::ActionRow::builder()
                    .title(title)
                    .subtitle(value)
                    .build();
                generation_group.add(&row);
            }
        }
        page.add(&generation_group);
        page
    }
}

impl Default for LlmProvidersManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Flatten the module's config table into display rows (PSD 5.2 sample keys).
fn generation_summary(config: &SlackMemConfig) -> Vec<(&'static str, String)> {
    let table = config
        .modules
        .get("llm_providers")
        .map(|module| &module.values);

    let str_value = |key: &str, fallback: &'static str| -> String {
        table
            .and_then(|values| values.get(key))
            .and_then(|value| value.as_str())
            .unwrap_or(fallback)
            .to_string()
    };

    vec![
        ("Active preset", str_value("active_preset", "none")),
        ("Answer style", str_value("answer_style", "balanced")),
        ("Memory window", str_value("memory_window", "medium_16k")),
        (
            "Request timeout",
            format!(
                "{} s",
                table
                    .and_then(|values| values.get("request_timeout_secs"))
                    .and_then(|value| value.as_integer())
                    .unwrap_or(120)
            ),
        ),
        (
            "Force JSON fallback",
            table
                .and_then(|values| values.get("force_json_fallback"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
                .to_string(),
        ),
    ]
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
        let providers: Vec<(String, bool)> = self
            .provider_handles()
            .iter()
            .map(|provider| {
                (
                    provider.info().display_name.to_string(),
                    provider.info().requires_api_key,
                )
            })
            .collect();
        let config = Arc::clone(&self.config);
        slots.register(UiSlotContribution::live(
            UiSlot::PreferencesPage,
            self.manifest().id,
            "AI Server",
            None,
            std::rc::Rc::new(move || {
                Self::build_preferences_page(&providers, &config).upcast::<gtk4::Widget>()
            }),
        ));
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.config = Arc::clone(&ctx.config);
        info!(
            module = self.manifest().id,
            providers = self.provider_handles().len(),
            "LLM provider hub initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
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
            config_path: None,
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
            vec!["AI Server", "Intelligence", "Slack Sync", "Storage & Privacy"],
            "llm_providers now owns the real AI Server tab"
        );
        assert_eq!(
            plan.preference_pages[0].module_id, "llm_providers",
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
}
