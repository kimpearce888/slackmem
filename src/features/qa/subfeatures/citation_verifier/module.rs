//! `qa.citation_verifier` — citation verifier subfeature (PSD 6.2,
//! tasks.json `P4-02`).
//!
//! Owns the deterministic `[Mx]` message tagging inside
//! `<slack_transcript>` framing, the mode templates, and the
//! streaming/post-generation citation verification. Exposed through the
//! PSD 4.1 capability mechanism (`shared::CitationVerifierHandle` — a
//! feature-level shared type so the qa manager survives this
//! subfeature's removal, PSD 8.2).

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::features::qa::shared::CitationVerifierHandle;

pub mod services;

use services::{transcript, verifier};

/// The citation verifier subfeature module.
pub struct CitationVerifierModule {
    /// Composition-root DatabaseHost slot (captured at `init`; resolved
    /// LAZILY — migrations fill the slot after module init).
    database_host_slot: Arc<
        std::sync::OnceLock<Arc<crate::core::shared_services::database_host::DatabaseHost>>,
    >,
}

impl CitationVerifierModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
        }
    }
}

impl Default for CitationVerifierModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for CitationVerifierModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_QA_CITATION_VERIFIER
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // reads the chunks tables only
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        info!(
            module = self.manifest().id,
            "citation verifier initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "citation verifier started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "citation verifier stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "citation verifier toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        let host_slot = Arc::clone(&self.database_host_slot);
        Some(Arc::new(CitationVerifierHandle {
            build_transcript: Arc::new(move |workspace_id, chunk_ids, date_labels| {
                let host_slot = Arc::clone(&host_slot);
                let workspace_id = workspace_id.to_string();
                let chunk_ids = chunk_ids.to_vec();
                let date_labels = date_labels.to_vec();
                Box::pin(async move {
                    let host = host_slot
                        .get()
                        .cloned()
                        .ok_or_else(|| "database host unavailable".to_string())?;
                    transcript::build_transcript(&host, &workspace_id, &chunk_ids, &date_labels)
                })
            }),
            verify: Arc::new(|answer: &str, max_tag: usize| {
                let answer = answer.to_string();
                Box::pin(async move { verifier::verify_answer(&answer, max_tag) })
            }),
            stream_scanner: Arc::new(|max_tag| {
                Box::pin(async move { verifier::CitationStream::new(max_tag) })
            }),
        }) as Arc<dyn DomainCapability>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn manifest_matches_generated_static() {
        let module = CitationVerifierModule::new();
        assert_eq!(module.manifest().id, "qa.citation_verifier");
        assert_eq!(module.manifest().parent, Some("qa"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"qa.citation_verifier"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(module.migrations().is_empty());
    }

    #[tokio::test]
    async fn capability_downcasts_and_verifies() {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-cite-{}-{n}",
            std::process::id()
        ));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(crate::core::shared_services::secrets::InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx).await.expect("migrations");

        // Seed one chunk so the transcript path reads real data.
        let host = ctx.database_host_slot.get().cloned().expect("host");
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO channels (workspace_id, id, name) VALUES ('T08ACME99', 'C01PLAT01', 'eng-platform')",
                [],
            )?;
            connection.execute(
                "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                    start_ts_ms, end_ts_ms, content_hash, indexed_at)
                 VALUES ('T08ACME99', 'C01PLAT01', 'channel', NULL,
                    'Channel: #eng-platform | Date: 2025-10-20 | Participants: @alex.rivera',
                    '[11:15] @alex.rivera: rollout started', 1761000000000, 1761000000000, 'hash1', '0')",
                [],
            )?;
            Ok(())
        })
        .expect("seed");

        let mut module = CitationVerifierModule::new();
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");
        let capability = module.domain_capability().expect("handle present");
        let any: Arc<dyn std::any::Any + Send + Sync> = capability;
        let handle = any
            .downcast::<CitationVerifierHandle>()
            .expect("downcast must recover the shared CitationVerifierHandle");

        // Transcript through the handle.
        let transcript = (handle.build_transcript)(
            "T08ACME99",
            &[1],
            &[(1, "2025-10-20".to_string())],
        )
        .await
        .expect("transcript");
        assert_eq!(transcript.max_tag, 1);
        assert!(transcript
            .framed
            .contains("[M1] 2025-10-20 11:15 @alex.rivera: rollout started"));

        // Verification through the handle.
        let verification = (handle.verify)("per [M1] and [M7]", transcript.max_tag).await;
        assert_eq!(verification.text, "per [M1] and ");
        assert_eq!(verification.invalid_tags, vec!["[M7]".to_string()]);

        // Streaming scanner through the handle.
        let mut scanner = (handle.stream_scanner)(transcript.max_tag).await;
        let out = scanner.feed("cite [M1] + [M9]");
        assert_eq!(out, "cite [M1] + ");
        assert_eq!(scanner.stripped(), 1);

        module.stop().await.expect("stop");
        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
