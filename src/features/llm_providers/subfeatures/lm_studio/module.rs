//! `llm_providers.lm_studio` — LM Studio provider subfeature
//! (PSD 6.3.2, tasks.json `P1-07`).
//!
//! Discovery uses `GET /api/v1/models` with the OpenAI-shape `/v1/models`
//! fallback, reading `state` and `max_context_length`; the optional model
//! load posts `context_length` + `flash_attention: true`. Inference goes
//! through `POST /v1/chat/completions` with `response_format: json_schema`
//! for structured output and the shared SSE decoder for streaming.
//!
//! Bearer auth is OPTIONAL and comes from the Linux Secret Service
//! (`llm_api_key:lm_studio`, PSD 5.3) at `init`; endpoint/timeout come from
//! the module's own config table (PSD 5.2). Behavior is verified offline
//! against `fixtures/llm_servers/lmstudio_*` in `services`.

use std::sync::Arc;
use std::time::Duration;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::llm_providers::shared::{LlmProvider, LlmProviderHandle};

pub mod services;

use self::services::{DEFAULT_BASE_URL, LmStudioProvider, ReqwestTransport, SECRET_ID};

/// The LM Studio provider subfeature module.
pub struct LmStudioModule {
    /// Shared provider state exposed to the hub manager through the PSD 4.1
    /// capability handle. Rebuilt at `init` with the configured endpoint.
    provider: Arc<LmStudioProvider<ReqwestTransport>>,
}

impl LmStudioModule {
    pub fn new() -> Self {
        // Bootstrap client: replaced at `init` once config is readable.
        let transport = ReqwestTransport::new(DEFAULT_BASE_URL, Duration::from_secs(120))
            .expect("reqwest client builds");
        Self {
            provider: Arc::new(LmStudioProvider::new(transport)),
        }
    }
}

impl Default for LmStudioModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for LmStudioModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_LLM_PROVIDERS_LM_STUDIO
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
                .get("llm_providers.lm_studio")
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

        // PSD 5.3/6.3.2: OPTIONAL Bearer token from the Secret Service.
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
        let provider = Arc::new(LmStudioProvider::new(transport));
        provider.set_bearer(bearer);
        self.provider = provider;

        info!(
            module = self.manifest().id,
            %base_url,
            timeout_secs,
            bearer_configured = self.provider.bearer_configured(),
            "LM Studio provider initialized (OpenAI route + json_schema)"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "LM Studio provider started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "LM Studio provider stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "LM Studio provider toggled");
        Ok(())
    }

    /// PSD 4.1 capability hand-off: the hub manager downcasts this to
    /// `LlmProviderHandle` and routes chat traffic through LM Studio.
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
    use crate::core::shared_services::secrets::{
        InMemorySecretStore, SecretStore, SecretValue,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-lmstudio-test-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = LmStudioModule::new();
        assert_eq!(module.manifest().id, "llm_providers.lm_studio");
        assert_eq!(module.manifest().parent, Some("llm_providers"));
        assert_eq!(module.manifest().entry_struct, "LmStudioModule");
        assert!(
            module
                .manifest()
                .provides
                .contains(&"llm_provider:lm_studio"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        // PSD 6.3.2: Bearer auth is OPTIONAL, not mandatory.
        assert!(!module.provider.info().requires_api_key);
        assert!(module.provider.info().optional_api_key);
        assert_eq!(
            module.provider.info().default_base_url,
            "http://127.0.0.1:1234"
        );
    }

    #[tokio::test]
    async fn init_pulls_optional_bearer_from_secret_store() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let secrets = Arc::new(InMemorySecretStore::new());
        secrets
            .set(SECRET_ID, SecretValue::new("sk-lmstudio-oo7"))
            .await
            .expect("secret stored");

        let manager = ApplicationManager::bootstrap_from(&env, Some(secrets))
            .await
            .expect("bootstrap succeeds");
        let ctx = manager.module_context();

        let mut module = LmStudioModule::new();
        assert!(!module.provider.bearer_configured());
        module.init(&ctx).await.expect("init");
        assert!(
            module.provider.bearer_configured(),
            "oo7-backed Bearer token wired at init"
        );
        module.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn init_without_secret_leaves_auth_absent() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("bootstrap succeeds");
        let ctx = manager.module_context();

        let mut module = LmStudioModule::new();
        module.init(&ctx).await.expect("init");
        assert!(
            !module.provider.bearer_configured(),
            "auth stays absent without a stored secret (PSD: optional)"
        );
        module.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn generated_tree_exposes_the_lm_studio_handle_to_the_hub() {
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
            child_ids.contains(&"llm_providers.lm_studio"),
            "lm_studio attached under the hub: {child_ids:?}"
        );

        let lm_studio = hub
            .children()
            .iter()
            .find(|child| child.manifest().id == "llm_providers.lm_studio")
            .expect("lm_studio child");
        let capability: Arc<dyn std::any::Any + Send + Sync> =
            lm_studio.domain_capability().expect("capability present");
        let handle = capability
            .downcast::<LlmProviderHandle>()
            .expect("handle type");
        assert_eq!(handle.0.info().id, "lm_studio");

        // The ledger still carries exactly four preference tabs, Tab 1 owned
        // by the hub (the Server App combo lists both providers now).
        let ledger = registry.collect_ui_slots(&ctx).await;
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.preference_pages.len(), 4);
        assert_eq!(plan.preference_pages[0].module_id, "collection");
        assert_eq!(plan.preference_pages[1].module_id, "llm_providers");

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
