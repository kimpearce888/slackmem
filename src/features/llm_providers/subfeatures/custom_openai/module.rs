//! `llm_providers.custom_openai` — user-defined OpenAI-compatible provider
//! subfeature (PSD 6.3.4, tasks.json `P1-09`).
//!
//! Works against standalone `llama-server`, `vLLM`, or any LAN endpoint:
//! `GET /v1/models` discovery (both OpenAI `data[]` and the richer REST
//! `models[]` shape), `POST /v1/chat/completions` inference with
//! `response_format: json_schema` when a schema is requested, and an
//! OPTIONAL Bearer token from the Linux Secret Service
//! (`llm_api_key:custom_openai`, PSD 5.3).
//!
//! The base URL is user-defined via `[modules."llm_providers.custom_openai"]
//! base_url` (PSD 5.2) and is wired live at `init` — the AI Server page's
//! URL row (same task) persists edits that land here on the next boot.
//! Behavior is verified offline by reusing the OpenAI-shape `lmstudio_*`
//! fixtures (identical wire format, PSD 7 fixture matrix).

use std::sync::Arc;
use std::time::Duration;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::llm_providers::shared::{LlmProvider, LlmProviderHandle};

pub mod services;

use self::services::{DEFAULT_BASE_URL, CustomOpenAiProvider, ReqwestTransport, SECRET_ID};

/// The custom OpenAI-compatible provider subfeature module.
pub struct CustomOpenAiModule {
    /// Shared provider state exposed to the hub manager through the PSD 4.1
    /// capability handle. Rebuilt at `init` with the configured endpoint.
    provider: Arc<CustomOpenAiProvider<ReqwestTransport>>,
}

impl CustomOpenAiModule {
    pub fn new() -> Self {
        // Bootstrap client: replaced at `init` once config is readable.
        let transport = ReqwestTransport::new(DEFAULT_BASE_URL, Duration::from_secs(120))
            .expect("reqwest client builds");
        Self {
            provider: Arc::new(CustomOpenAiProvider::new(transport)),
        }
    }
}

impl Default for CustomOpenAiModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for CustomOpenAiModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_LLM_PROVIDERS_CUSTOM_OPENAI
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        // PSD 5.2: strictly the module's own table(s) + the hub's timeout.
        let (base_url, timeout_secs) = {
            let config = ctx.config.read().await;
            let base_url = config
                .modules
                .get("llm_providers.custom_openai")
                .and_then(|module| module.values.get("base_url"))
                .and_then(|value| value.as_str())
                .unwrap_or(DEFAULT_BASE_URL)
                .to_string();
            let timeout_secs = config
                .modules
                .get("llm_providers")
                .and_then(|module| module.values.get("request_timeout_secs"))
                .and_then(|value| value.as_integer())
                .unwrap_or(120)
                .max(1) as u64;
            (base_url, timeout_secs)
        };

        // PSD 5.3/6.3.4: OPTIONAL Bearer token from the Secret Service.
        let bearer = match ctx.secrets.get(SECRET_ID).await {
            Ok(Some(value)) => Some(value.expose().to_string()),
            Ok(None) => None,
            Err(err) => {
                info!(
                    module = self.manifest().id,
                    error = %err,
                    "secret lookup failed; continuing without Bearer auth"
                );
                None
            }
        };

        let transport = ReqwestTransport::new(&base_url, Duration::from_secs(timeout_secs))
            .map_err(|err| ModuleError::Init(err.to_string()))?;
        let provider = Arc::new(CustomOpenAiProvider::new(transport));
        provider.set_bearer(bearer);
        self.provider = provider;

        info!(
            module = self.manifest().id,
            %base_url,
            timeout_secs,
            bearer_configured = self.provider.bearer_configured(),
            "custom OpenAI-compatible provider initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "custom provider started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "custom provider stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "custom provider toggled");
        Ok(())
    }

    /// PSD 4.1 capability hand-off: the hub manager downcasts this to
    /// `LlmProviderHandle` and routes chat traffic through the endpoint.
    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        Some(Arc::new(LlmProviderHandle(
            Arc::clone(&self.provider) as Arc<dyn LlmProvider>
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ApplicationManager;
    use crate::core::application::gui_shell::ShellPlan;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::{InMemorySecretStore, SecretStore, SecretValue};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-custom-openai-test-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = CustomOpenAiModule::new();
        assert_eq!(module.manifest().id, "llm_providers.custom_openai");
        assert_eq!(module.manifest().parent, Some("llm_providers"));
        assert_eq!(module.manifest().entry_struct, "CustomOpenAiModule");
        assert!(
            module
                .manifest()
                .provides
                .contains(&"llm_provider:custom_openai"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        // PSD 6.3.4: Bearer auth is OPTIONAL.
        assert!(!module.provider.info().requires_api_key);
        assert!(module.provider.info().optional_api_key);
    }

    #[tokio::test]
    async fn init_applies_configured_url_and_optional_key() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let secrets = Arc::new(InMemorySecretStore::new());
        secrets
            .set(SECRET_ID, SecretValue::new("sk-lan"))
            .await
            .expect("secret stored");

        let manager = ApplicationManager::bootstrap_from(&env, Some(secrets))
            .await
            .expect("bootstrap succeeds");
        let ctx = manager.module_context();

        // User-defined URL (PSD 6.3.4) — e.g. a LAN llama-server.
        {
            let mut config = ctx.config.write().await;
            let mut values = toml::Table::new();
            values.insert("base_url".into(), "http://192.168.1.20:8000".into());
            config.modules.insert(
                "llm_providers.custom_openai".into(),
                crate::core::shared_services::config::ModuleConfig {
                    enabled: Some(true),
                    values,
                },
            );
        }

        let mut module = CustomOpenAiModule::new();
        assert!(!module.provider.bearer_configured());
        module.init(&ctx).await.expect("init");
        assert!(module.provider.bearer_configured());
        module.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn generated_tree_exposes_the_custom_handle_to_the_hub() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("bootstrap succeeds");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        registry.start_all(&ctx).await.expect("modules start");

        let modules = registry.walk();
        let hub = modules
            .iter()
            .find(|m| m.manifest().id == "llm_providers")
            .and_then(|m| m.as_manager_ref())
            .expect("hub is a manager");
        let child_ids: Vec<&str> = hub
            .children()
            .iter()
            .map(|child| child.manifest().id)
            .collect();
        assert!(
            child_ids.contains(&"llm_providers.custom_openai"),
            "custom_openai attached under the hub: {child_ids:?}"
        );

        let custom = hub
            .children()
            .iter()
            .find(|child| child.manifest().id == "llm_providers.custom_openai")
            .expect("custom_openai child");
        let capability: Arc<dyn std::any::Any + Send + Sync> =
            custom.domain_capability().expect("capability present");
        let handle = capability
            .downcast::<LlmProviderHandle>()
            .expect("handle type");
        assert_eq!(handle.0.info().id, "custom_openai");

        // The ledger still carries exactly four preference tabs, Tab 1 owned
        // by the hub (the Server App combo lists all four providers now).
        let ledger = registry.collect_ui_slots(&ctx).await;
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.preference_pages.len(), 4);
        assert_eq!(plan.preference_pages[0].module_id, "collection");
        assert_eq!(plan.preference_pages[1].module_id, "llm_providers");

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
