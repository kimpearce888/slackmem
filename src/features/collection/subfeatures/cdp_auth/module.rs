//! `collection.cdp_auth` — one-shot browser auth bootstrap subfeature
//! (PSD 6.1 subfeature 2, tasks.json `P2-04`).
//!
//! Discovers a system Chromium-family browser, launches it through
//! `chromiumoxide` with an EPHEMERAL `/tmp/slackmem-auth-<uuid>` profile
//! (mode 0700), polls `localStorage.localConfig_v2` for the `xoxc-`
//! session token, reads the `d` cookie (`xoxd-`) via CDP, validates the
//! pair against Slack's `/api/auth.test`, persists
//! `slack_xoxc:<team_id>` / `slack_xoxd:<team_id>` to the Secret Service
//! (PSD 5.3), and immediately kills the browser and wipes the profile.
//!
//! The whole orchestration runs through the `AuthBrowser` trait surface
//! (`services::run_bootstrap`) — the production `chromiumoxide`
//! implementation and the offline fixture fake share it, so every step
//! except the actual process launch is unit-verified offline.
//!
//! Contributes the **"Sign In / Re-Authenticate"** row to the Slack Sync
//! preferences tab (PSD 4.3).

use std::sync::Arc;

use adw::prelude::*;
use libadwaita as adw;
use tracing::info;

use crate::core::application::ui_slots::{UiSlot, UiSlotContribution};
use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
#[cfg(test)]
use crate::core::shared_services::secrets::InMemorySecretStore;

pub mod services;

use self::services::{create_ephemeral_profile, discover_on_path, wipe_profile, AuthBrowser};

/// The CDP auth bootstrap subfeature module.
pub struct CdpAuthModule {
    /// Secret Service handle (PSD 5.3) captured at `init`.
    #[allow(dead_code)] // consumed by the bootstrap flow (P2-05 backfill wiring)
    secrets: Option<Arc<dyn crate::core::shared_services::secrets::SecretStore>>,
}

impl CdpAuthModule {
    pub fn new() -> Self {
        Self { secrets: None }
    }

    /// The discovered browser binaries (surfaced for diagnostics).
    pub fn discovered_browsers(&self) -> Vec<std::path::PathBuf> {
        discover_on_path()
    }

    /// Ephemeral profile creation + wipe round-trip used by the production
    /// bootstrap (exposed for the integration wiring at P2-05).
    pub fn ephemeral_profile(
        &self,
        uuid: &str,
    ) -> Result<std::path::PathBuf, ModuleError> {
        create_ephemeral_profile(&std::env::temp_dir(), uuid)
            .map_err(|err| ModuleError::Init(err.to_string()))
    }

    /// Wipe an ephemeral profile (PSD 6.1.2 cleanup half).
    pub fn wipe(&self, profile: &std::path::Path) -> bool {
        wipe_profile(profile)
    }

    /// Production browser runner: builds a [`ChromiumBrowserRunner`] for
    /// the given binary/profile (typed marker; the chromiumoxide session
    /// opens lazily inside the runner).
    pub fn runner(
        &self,
        binary: std::path::PathBuf,
        profile: std::path::PathBuf,
    ) -> ChromiumBrowserRunner {
        ChromiumBrowserRunner::new(binary, profile)
    }
}

impl Default for CdpAuthModule {
    fn default() -> Self {
        Self::new()
    }
}

/// Production [`AuthBrowser`] implementation over chromiumoxide. The
/// session opens on `navigate`; `shutdown` closes the browser and wipes
/// the profile directory (PSD 6.1.2 cleanup mandate).
pub struct ChromiumBrowserRunner {
    pub binary: std::path::PathBuf,
    pub profile: std::path::PathBuf,
    /// Open browser session (lazy; set by `navigate`). The page handle
    /// keeps the target alive; the browser keeps the connection.
    session: Option<chromiumoxide::Browser>,
    page: Option<chromiumoxide::Page>,
}

impl ChromiumBrowserRunner {
    pub fn new(binary: std::path::PathBuf, profile: std::path::PathBuf) -> Self {
        Self {
            binary,
            profile,
            session: None,
            page: None,
        }
    }
}

#[async_trait::async_trait]
impl AuthBrowser for ChromiumBrowserRunner {
    async fn navigate(&mut self, url: &str) -> Result<(), services::AuthError> {
        let config = chromiumoxide::BrowserConfig::builder()
            .chrome_executable(&self.binary)
            .arg(format!("--user-data-dir={}", self.profile.display()))
            .window_size(1280, 800)
            .build()
            .map_err(services::AuthError::Http)?;
        let (browser, mut handler) = chromiumoxide::Browser::launch(config)
            .await
            .map_err(|err| services::AuthError::Http(err.to_string()))?;
        // Drive the CDP handler stream or the browser never processes
        // commands (chromiumoxide's documented usage pattern).
        tokio::spawn(async move {
            use futures::StreamExt;
            while handler.next().await.is_some() {}
        });
        let page = browser
            .new_page(url)
            .await
            .map_err(|err| services::AuthError::Http(err.to_string()))?;
        // The page handle keeps the target alive; the browser keeps the
        // connection. Both stay in the runner for the one-shot flow.
        self.session = Some(browser);
        self.page = Some(page);
        Ok(())
    }

    async fn read_local_storage(
        &mut self,
        key: &str,
    ) -> Result<Option<String>, services::AuthError> {
        let page = self
            .page
            .as_ref()
            .ok_or_else(|| services::AuthError::Http("browser session not open".into()))?;
        let value = page
            .evaluate(format!("window.localStorage.getItem({key:?})"))
            .await
            .map_err(|err| services::AuthError::Http(err.to_string()))?
            .into_value::<Option<String>>()
            .map_err(|err| services::AuthError::Http(err.to_string()))?;
        Ok(value)
    }

    async fn cookies(&mut self) -> Result<Vec<services::Cookie>, services::AuthError> {
        let page = self
            .page
            .as_ref()
            .ok_or_else(|| services::AuthError::Http("browser session not open".into()))?;
        let raw = page
            .get_cookies()
            .await
            .map_err(|err| services::AuthError::Http(err.to_string()))?;
        Ok(raw
            .into_iter()
            .map(|cookie| services::Cookie {
                name: cookie.name,
                value: cookie.value,
            })
            .collect())
    }

    async fn shutdown(mut self: Box<Self>) -> Result<(), services::AuthError> {
        if let Some(mut browser) = self.session.take() {
            let _ = browser.close().await;
        }
        // PSD 6.1.2: the profile directory is wiped immediately.
        let _ = wipe_profile(&self.profile);
        Ok(())
    }
}

/// Marker capability (PSD 4.1) marking the subfeature as attached.
struct AuthCapability;

#[async_trait::async_trait]
impl FeatureModule for CdpAuthModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_COLLECTION_CDP_AUTH
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new()
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.secrets = Some(Arc::clone(&ctx.secrets));
        info!(
            module = self.manifest().id,
            browsers = self.discovered_browsers().len(),
            "CDP auth bootstrap initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "CDP auth bootstrap started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "CDP auth bootstrap stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "CDP auth bootstrap toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        Some(Arc::new(AuthCapability))
    }

    fn register_ui(&self, slots: &mut crate::core::application::ui_slots::UiSlotRegistry) {
        // PSD 4.3: the "Sign In / Re-Authenticate" row (activation wiring
        // lands with the sync subfeatures).
        slots.register(UiSlotContribution::live(
            UiSlot::PreferencesSection,
            self.manifest().id,
            "Sign In / Re-Authenticate",
            Some("settings.slack_sync"),
            std::rc::Rc::new(move || {
                let row = adw::ActionRow::builder()
                    .title("Sign In / Re-Authenticate")
                    .subtitle(
                        "One-shot browser bootstrap: launches an isolated \
                         Chromium profile, captures the Slack session tokens \
                         via CDP, validates them and wipes the profile.",
                    )
                    .build();
                let badge = gtk4::Label::new(Some("one-shot"));
                badge.add_css_class("dim-label");
                row.add_suffix(&badge);
                row.upcast::<gtk4::Widget>()
            }),
        ));
        info!(module = self.manifest().id, "Sign In row registered");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::ApplicationManager;
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-cdp-auth-module-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_matches_generated_static() {
        let module = CdpAuthModule::new();
        assert_eq!(module.manifest().id, "collection.cdp_auth");
        assert_eq!(module.manifest().parent, Some("collection"));
        assert_eq!(module.manifest().entry_struct, "CdpAuthModule");
        assert!(
            module
                .manifest()
                .provides
                .contains(&"collection.cdp_auth"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(
            module
                .manifest()
                .ui_slots
                .contains(&"preferences.slack_sync.section"),
            "the Sign In row is declared in feature.toml"
        );
    }

    #[tokio::test]
    async fn init_captures_secrets_and_reports_discovery() {
        let root = unique_root();
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();

        let mut module = CdpAuthModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");
        // Discovery ran (the sandbox may or may not carry browsers; the
        // count is informational).
        let _ = module.discovered_browsers();
        module.stop().await.expect("stop");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ephemeral_profile_roundtrip_through_the_module() {
        let module = CdpAuthModule::new();
        let profile = module.ephemeral_profile("module-test").expect("profile");
        assert!(
            profile.to_string_lossy().contains("slackmem-auth-module-test"),
            "{profile:?}"
        );
        assert!(module.wipe(&profile));
        assert!(!profile.exists());
    }
}
