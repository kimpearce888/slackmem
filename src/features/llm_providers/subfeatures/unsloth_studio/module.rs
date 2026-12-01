//! `llm_providers.unsloth_studio` — Unsloth Studio provider subfeature
//! (PSD 6.3.3, tasks.json `P1-08`).
//!
//! Endpoint defaults to `http://127.0.0.1:8888` with an automatic `:8000`
//! probe on connection refusal. Discovery uses `GET /v1/models` enriched
//! via `GET /v1/props`; inference streams through `POST /v1/chat/completions`
//! where **every request unconditionally carries `enable_tools: false`** to
//! block server-side host Python/bash/web tool execution.
//!
//! Bearer auth is MANDATORY (PSD 6.3.3): the token (`sk-unsloth-...`) comes
//! from the Linux Secret Service (`llm_api_key:unsloth_studio`, PSD 5.3).
//! A missing key does not crash boot — the module logs the inline setup
//! hint and the provider surfaces [`LlmError::MissingApiKey`] on use; the
//! preferences UI (P1-09) renders the hint. Behavior is verified offline
//! against `fixtures/llm_servers/unsloth_*` in `services`.

use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::llm_providers::shared::{LlmProvider, LlmProviderHandle};

pub mod services;

use self::services::{DEFAULT_BASE_URL, ReqwestTransport, SECRET_ID, UnslothStudioProvider};

/// Inline setup hint surfaced when the mandatory key is absent (PSD 6.3.3).
pub const SETUP_HINT: &str = "Unsloth Studio requires a Bearer key \
    (sk-unsloth-...). Create it in Unsloth Studio and store it via \
    Settings → AI Server → API key for Unsloth Studio.";

/// The Unsloth Studio provider subfeature module.
pub struct UnslothStudioModule {
    /// Shared provider state exposed to the hub manager through the PSD 4.1
    /// capability handle. Rebuilt at `init` with the configured endpoint.
    provider: Arc<UnslothStudioProvider<ReqwestTransport>>,
}

impl UnslothStudioModule {
    pub fn new() -> Self {
        // Bootstrap client: replaced at `init` once config is readable.
        let transport = ReqwestTransport::new(DEFAULT_BASE_URL, Duration::from_secs(120))
            .expect("reqwest client builds");
        Self {
            provider: Arc::new(UnslothStudioProvider::new(transport)),
        }
    }
}

impl Default for UnslothStudioModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for UnslothStudioModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_LLM_PROVIDERS_UNSLOTH_STUDIO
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
                .get("llm_providers.unsloth_studio")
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

        // PSD 5.3/6.3.3: MANDATORY Bearer token from the Secret Service. A
        // missing key keeps boot alive but the provider refuses every call
        // with the inline setup hint (surfaced by the preferences UI).
        let bearer = match ctx.secrets.get(SECRET_ID).await {
            Ok(Some(value)) => Some(value.expose().to_string()),
            Ok(None) => {
                warn!(
                    module = self.manifest().id,
                    hint = SETUP_HINT,
                    "Unsloth Studio Bearer key is not configured yet"
                );
                None
            }
            Err(err) => {
                warn!(
                    module = self.manifest().id,
                    error = %err,
                    hint = SETUP_HINT,
                    "secret lookup failed; provider stays locked until a key exists"
                );
                None
            }
        };

        let transport = ReqwestTransport::new(&base_url, Duration::from_secs(timeout_secs))
            .map_err(|err| ModuleError::Init(err.to_string()))?;
        let provider = Arc::new(UnslothStudioProvider::new(transport));
        provider.set_bearer(bearer);
        self.provider = provider;

        info!(
            module = self.manifest().id,
            %base_url,
            timeout_secs,
            bearer_configured = self.provider.bearer_configured(),
            "Unsloth Studio provider initialized (enable_tools=false enforced)"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Unsloth Studio provider started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Unsloth Studio provider stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Unsloth Studio provider toggled");
        Ok(())
    }

    /// PSD 4.1 capability hand-off: the hub manager downcasts this to
    /// `LlmProviderHandle` and routes chat traffic through Unsloth Studio.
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
            "slackmem-unsloth-test-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = UnslothStudioModule::new();
        assert_eq!(module.manifest().id, "llm_providers.unsloth_studio");
        assert_eq!(module.manifest().parent, Some("llm_providers"));
        assert_eq!(module.manifest().entry_struct, "UnslothStudioModule");
        assert!(
            module
                .manifest()
                .provides
                .contains(&"llm_provider:unsloth_studio"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        // PSD 6.3.3: MANDATORY Bearer auth + inline setup hint.
        assert!(module.provider.info().requires_api_key);
        assert!(!module.provider.info().optional_api_key);
        assert_eq!(
            module.provider.info().default_base_url,
            "http://127.0.0.1:8888"
        );
        assert!(SETUP_HINT.contains("sk-unsloth-"));
    }

    #[tokio::test]
    async fn init_pulls_mandatory_bearer_from_secret_store() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let secrets = Arc::new(InMemorySecretStore::new());
        secrets
            .set(SECRET_ID, SecretValue::new("sk-unsloth-oo7"))
            .await
            .expect("secret stored");

        let manager = ApplicationManager::bootstrap_from(&env, Some(secrets))
            .await
            .expect("bootstrap succeeds");
        let ctx = manager.module_context();

        let mut module = UnslothStudioModule::new();
        assert!(!module.provider.bearer_configured());
        module.init(&ctx).await.expect("init");
        assert!(
            module.provider.bearer_configured(),
            "mandatory oo7-backed Bearer token wired at init"
        );
        module.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn init_without_secret_stays_alive_but_locked() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("bootstrap succeeds");
        let ctx = manager.module_context();

        let mut module = UnslothStudioModule::new();
        // Boot survives a missing key (first-run UX); the provider stays
        // locked and every call surfaces MissingApiKey (see services tests).
        module.init(&ctx).await.expect("init");
        assert!(!module.provider.bearer_configured());
        module.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn generated_tree_exposes_the_unsloth_handle_to_the_hub() {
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
            child_ids.contains(&"llm_providers.unsloth_studio"),
            "unsloth_studio attached under the hub: {child_ids:?}"
        );

        let unsloth = hub
            .children()
            .iter()
            .find(|child| child.manifest().id == "llm_providers.unsloth_studio")
            .expect("unsloth_studio child");
        let capability: Arc<dyn std::any::Any + Send + Sync> =
            unsloth.domain_capability().expect("capability present");
        let handle = capability
            .downcast::<LlmProviderHandle>()
            .expect("handle type");
        assert_eq!(handle.0.info().id, "unsloth_studio");

        // The ledger still carries exactly four preference tabs, Tab 1 owned
        // by the hub (the Server App combo lists three providers now).
        let ledger = registry.collect_ui_slots(&ctx).await;
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.preference_pages.len(), 4);
        assert_eq!(plan.preference_pages[0].module_id, "collection");
        assert_eq!(plan.preference_pages[1].module_id, "llm_providers");

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
