//! `llm_providers.ollama` — native Ollama provider subfeature
//! (PSD 6.3.1, tasks.json `P1-06`).
//!
//! Inference goes strictly through Ollama's native `POST /api/chat` with
//! explicit `options.num_ctx` and native `format` JSON schema — never the
//! OpenAI-compatible route (statically enforced by `verify.sh`). Discovery
//! uses `GET /api/tags` + `POST /api/show`. No API key exists for Ollama, so
//! the preferences API-key row stays hidden
//! ([`ProviderInfo::requires_api_key`] is `false`).
//!
//! Endpoint/timeout configuration comes from the module's own config table
//! (`[modules."llm_providers.ollama"] base_url`, PSD 5.2) at `init`; the
//! behavior itself is verified offline against `fixtures/llm_servers/ollama_*`
//! in `services` (PSD 7 fixture matrix).

use std::sync::Arc;
use std::time::Duration;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::llm_providers::shared::{LlmProvider, LlmProviderHandle};

pub mod services;

use self::services::{DEFAULT_BASE_URL, OllamaProvider, ReqwestTransport};

/// The Ollama provider subfeature module.
pub struct OllamaModule {
    /// Shared provider state exposed to the hub manager through the PSD 4.1
    /// capability handle. Rebuilt at `init` with the configured endpoint.
    provider: Arc<OllamaProvider<ReqwestTransport>>,
}

impl OllamaModule {
    pub fn new() -> Self {
        // Bootstrap client: replaced at `init` once config is readable.
        let transport = ReqwestTransport::new(DEFAULT_BASE_URL, Duration::from_secs(120))
            .expect("reqwest client builds");
        Self {
            provider: Arc::new(OllamaProvider::new(transport)),
        }
    }
}

impl Default for OllamaModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for OllamaModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_LLM_PROVIDERS_OLLAMA
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        // PSD 5.2: strictly the module's own table(s).
        let (base_url, timeout_secs) = {
            let config = ctx.config.read().await;
            let base_url = config
                .modules
                .get("llm_providers.ollama")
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

        let transport = ReqwestTransport::new(&base_url, Duration::from_secs(timeout_secs))
            .map_err(|err| ModuleError::Init(err.to_string()))?;
        self.provider = Arc::new(OllamaProvider::new(transport));

        info!(
            module = self.manifest().id,
            %base_url,
            timeout_secs,
            "Ollama provider initialized (native /api/chat only)"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Ollama provider started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Ollama provider stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Ollama provider toggled");
        Ok(())
    }

    /// PSD 4.1 capability hand-off: the hub manager downcasts this to
    /// `LlmProviderHandle` and routes chat traffic through the native API.
    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        Some(Arc::new(LlmProviderHandle(
            Arc::clone(&self.provider) as Arc<dyn LlmProvider>
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::gui_shell::ShellPlan;
    use crate::core::application::ApplicationManager;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-ollama-test-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = OllamaModule::new();
        assert_eq!(module.manifest().id, "llm_providers.ollama");
        assert_eq!(module.manifest().parent, Some("llm_providers"));
        assert_eq!(module.manifest().entry_struct, "OllamaModule");
        assert!(
            module
                .manifest()
                .provides
                .contains(&"llm_provider:ollama"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        // PSD 6.3.1: no API key — the preferences key row stays hidden.
        assert!(!module.provider.info().requires_api_key);
        assert_eq!(module.provider.info().default_base_url, "http://127.0.0.1:11434");
    }

    #[tokio::test]
    async fn generated_tree_exposes_the_ollama_handle_to_the_hub() {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap succeeds");

        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        registry.start_all(&ctx).await.expect("modules start");

        // Walk the tree and find the hub through its runtime manifests.
        let modules = registry.walk();
        let hub_id = modules
            .iter()
            .find(|m| m.manifest().id == "llm_providers")
            .map(|m| m.manifest().id)
            .expect("hub present");

        // The hub's own ledger view (from the module tests in llm_providers)
        // covers routing; here we assert the tree-level wiring: the hub is a
        // manager whose children include the ollama subfeature.
        let hub = modules
            .iter()
            .find(|m| m.manifest().id == hub_id)
            .and_then(|m| m.as_manager_ref())
            .expect("hub is a manager");
        let child_ids: Vec<&str> = hub
            .children()
            .iter()
            .map(|child| child.manifest().id)
            .collect();
        assert!(
            child_ids.contains(&"llm_providers.ollama"),
            "ollama attached under the hub: {child_ids:?}"
        );

        // The provider handle is exposed through the capability mechanism.
        let ollama = hub
            .children()
            .iter()
            .find(|child| child.manifest().id == "llm_providers.ollama")
            .expect("ollama child");
        let capability: Arc<dyn std::any::Any + Send + Sync> =
            ollama.domain_capability().expect("capability present");
        let handle = capability
            .downcast::<LlmProviderHandle>()
            .expect("handle type");
        assert_eq!(handle.0.info().id, "ollama");

        // The ledger still carries exactly four preference tabs, Tab 1 owned
        // by the hub (the Server App combo now lists Ollama dynamically).
        let ledger = registry.collect_ui_slots(&ctx).await;
        let plan = ShellPlan::build(&ledger);
        assert_eq!(plan.preference_pages.len(), 4);
        assert_eq!(plan.preference_pages[0].module_id, "collection");
        assert_eq!(plan.preference_pages[1].module_id, "llm_providers");

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
