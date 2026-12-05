//! `qa` — answer-pipeline feature manager (PSD 6.2, tasks.json `P4-02`).
//!
//! Orchestrates retrieval → transcript → mode template → engine →
//! verification:
//! * `prepare_prompt` — pulls the hybrid retrieval through the CORE
//!   retrieval bridge (PSD 4.1 shared-services slot; no cross-feature
//!   code imports), frames the deterministic `[Mx]` transcript via the
//!   citation-verifier child, and assembles the mode-template prompt,
//! * `finalize_answer` — post-generation `[Mx]` verification (invalid
//!   tags stripped + flagged),
//! * `stream_scanner` — the streaming verifier the assistant flow feeds
//!   model tokens into (P4-03 consumes).
//! Removing the verifier child degrades every path to pass-through
//! (PSD 6.2 graceful fallback); an absent search feature yields an empty
//! transcript.

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};
use crate::core::shared_services::answer_bridge::{
    publish_answer_pipeline, AnswerLite, CitedMessageLite, PreparedPromptLite,
};
use crate::core::shared_services::retrieval::take_search_and_rank;
use crate::features::qa::shared::{
    CitationVerifierHandle, EngineHandle, PreparedPrompt, QaMode, Verification,
};

/// The question-answering feature manager.
pub struct QaManager {
    children: ManagerCore,
    /// The search feature's retrieval pipeline (core bridge slot).
    search_and_rank: Option<crate::core::shared_services::retrieval::SearchAndRankFn>,
    /// The answer engine (tests inject [`StubEngine`]; production wiring
    /// lands with `P4-03`'s assistant flow over the active LLM provider).
    engine: Option<EngineHandle>,
}

impl QaManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
            search_and_rank: None,
            engine: None,
        }
    }

    /// Swap the answer engine (tests inject the stub; P4-03 wires the
    /// active LLM provider).
    pub fn with_engine(&mut self, engine: EngineHandle) -> &mut Self {
        self.engine = Some(engine);
        self
    }

    fn verifier_handle(&self) -> Option<CitationVerifierHandle> {
        for module in self.children.children() {
            if !module.manifest().provides.contains(&"qa.citation_verifier") {
                continue;
            }
            let Some(capability) = module.domain_capability() else {
                continue;
            };
            let any: Arc<dyn std::any::Any + Send + Sync> = capability;
            if let Ok(handle) = Arc::clone(&any).downcast::<CitationVerifierHandle>() {
                return Some((*handle).clone());
            }
        }
        None
    }

    /// Retrieve + rank through the core bridge (PSD 4.1 shared services).
    async fn ranked_chunks(
        &self,
        workspace_id: &str,
        query: &str,
    ) -> Vec<crate::core::shared_services::retrieval::RankedChunkLite> {
        match &self.search_and_rank {
            Some(pipeline) => pipeline(workspace_id, query).await.unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// Build the fully-framed prompt for one question + mode (PSD 6.2):
    /// retrieval → `[Mx]` transcript framing → mode-template assembly.
    pub async fn prepare_prompt(
        &self,
        workspace_id: &str,
        query: &str,
        mode: &str,
    ) -> Result<PreparedPrompt, QaError> {
        let mode = QaMode::parse(mode);
        let ranked = self.ranked_chunks(workspace_id, query).await;
        let chunk_ids: Vec<i64> = ranked.iter().map(|chunk| chunk.chunk_id).collect();
        let date_labels = ranked
            .iter()
            .map(|chunk| {
                (
                    chunk.chunk_id,
                    super::shared::utc_date_label(chunk.start_ts_ms),
                )
            })
            .collect::<Vec<_>>();

        let Some(verifier) = self.verifier_handle() else {
            // No verifier child: answer without a transcript (pass-through).
            return Ok(PreparedPrompt {
                mode: mode.as_str().to_string(),
                system: QaMode::system_instructions(mode).to_string(),
                user: QaMode::user_framing(mode, query),
                transcript: super::shared::TranscriptLite::empty(),
            });
        };

        let transcript = (verifier.build_transcript)(workspace_id, &chunk_ids, &date_labels)
            .await
            .map_err(QaError::Pipeline)?;
        let lite = super::shared::TranscriptLite::from(&transcript);
        let system = format!(
            "{}\n\nCitation rules: cite messages as [M1], [M2], … using ONLY the tags \
             present in the <slack_transcript> block. Never invent tags.",
            QaMode::system_instructions(mode)
        );
        let user = format!(
            "{}\n\n{}\n\nAnswer with [Mx] citations.",
            QaMode::user_framing(mode, query),
            transcript.framed
        );
        Ok(PreparedPrompt {
            mode: mode.as_str().to_string(),
            system,
            user,
            transcript: lite,
        })
    }

    /// Post-generation verification (PSD 6.2): invalid `[Mx]` tags are
    /// stripped and flagged. Without the verifier child the answer passes
    /// through untouched.
    pub async fn finalize_answer(
        &self,
        transcript_max_tag: usize,
        answer: &str,
    ) -> Result<Verification, QaError> {
        match self.verifier_handle() {
            Some(verifier) => Ok((verifier.verify)(answer, transcript_max_tag).await),
            None => Ok(Verification {
                text: answer.to_string(),
                invalid_tags: Vec::new(),
                stripped: 0,
            }),
        }
    }

    /// A fresh streaming scanner for one answer stream (PSD 6.2; the
    /// P4-03 assistant flow feeds model tokens into it). Without the
    /// verifier child this returns `None`.
    pub async fn stream_scanner(
        &self,
        transcript_max_tag: usize,
    ) -> Option<crate::features::qa::shared::CitationStream> {
        let verifier = self.verifier_handle()?;
        Some((verifier.stream_scanner)(transcript_max_tag).await)
    }

    /// The full answer pipeline against the configured engine: prepare →
    /// complete → verify. Without an engine this returns an error
    /// (the P4-03 assistant wires the active LLM provider).
    pub async fn answer(
        &self,
        workspace_id: &str,
        query: &str,
        mode: &str,
    ) -> Result<Verification, QaError> {
        let engine = self.engine.as_ref().ok_or(QaError::EngineUnavailable)?;
        let prompt = self.prepare_prompt(workspace_id, query, mode).await?;
        let raw = engine
            .0
            .complete(&prompt.system, &prompt.user)
            .await
            .map_err(QaError::Pipeline)?;
        self.finalize_answer(prompt.transcript.max_tag, &raw)
            .await
    }
}

impl Default for QaManager {
    fn default() -> Self {
        Self::new()
    }
}

/// QA failure surfaced to callers (assistant wiring, P4-03+).
#[derive(Debug, thiserror::Error)]
pub enum QaError {
    /// No answer engine configured yet (P4-03 wires the LLM provider).
    #[error("answer engine unavailable (no active LLM provider wired)")]
    EngineUnavailable,
    /// A pipeline component failed.
    #[error("{0}")]
    Pipeline(String),
}

#[async_trait::async_trait]
impl FeatureModule for QaManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_QA
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        Vec::new() // qa owns no tables; the transcript reads chunks
    }

    async fn init(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // Pull the search feature's retrieval pipeline through the CORE
        // shared-services bridge (PSD 4.1; no cross-feature imports). The
        // search manager publishes at START (children fully initialized).
        self.search_and_rank = take_search_and_rank();
        info!(
            module = self.manifest().id,
            retrieval_attached = self.search_and_rank.is_some(),
            "QA manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // PSD 4.1 down-flow: publish the prompt-preparation pipeline
        // (retrieval → [Mx] transcript → mode template) through the CORE
        // answer bridge so the Ask View reaches it with NO cross-feature
        // code imports. Everything captured is clonable: the retrieval
        // slot closure, the verifier handle, and mode data.
        // P1 fix: qa init runs before ANY start (init_all precedes
        // start_all), so the init-time pull always misses the slot —
        // the search manager only publishes at ITS start. Re-pull here
        // so the retrieval_attached telemetry and the captured closure
        // copy reflect the live pipeline.
        if self.search_and_rank.is_none() {
            self.search_and_rank = take_search_and_rank();
            info!(
                module = self.manifest().id,
                retrieval_attached = self.search_and_rank.is_some(),
                "QA retrieval slot re-checked at start"
            );
        }
        let verifier = self.verifier_handle();
        let verifier_for_prepare = verifier.clone();
        let search_and_rank = self.search_and_rank.clone();
        let prepare: crate::core::shared_services::answer_bridge::PreparePromptFn =
            Arc::new(move |workspace_id: &str, query: &str, mode: &str| {
                let verifier = verifier_for_prepare.clone();
                let search_and_rank = search_and_rank.clone();
                let workspace_id = workspace_id.to_string();
                let query = query.to_string();
                let mode = QaMode::parse(mode);
                Box::pin(async move {
                    let qa_mode = mode;
                    // P1 fix (second belt): even at start the slot can
                    // still be empty if qa starts before search in the
                    // topological walk. By the time an ask runs the
                    // slot is long-published — re-check it per call
                    // (take is a non-destructive clone, idempotent).
                    let search_and_rank =
                        search_and_rank.or_else(take_search_and_rank);
                    let ranked = match &search_and_rank {
                        Some(pipeline) => pipeline(&workspace_id, &query).await.unwrap_or_default(),
                        None => Vec::new(),
                    };
                    let chunk_ids: Vec<i64> =
                        ranked.iter().map(|chunk| chunk.chunk_id).collect();
                    let date_labels = ranked
                        .iter()
                        .map(|chunk| {
                            (
                                chunk.chunk_id,
                                super::shared::utc_date_label(chunk.start_ts_ms),
                            )
                        })
                        .collect::<Vec<_>>();
                    let verifier = verifier.ok_or_else(|| {
                        "citation verifier subfeature unavailable".to_string()
                    })?;
                    let transcript = (verifier.build_transcript)(
                        &workspace_id,
                        &chunk_ids,
                        &date_labels,
                    )
                    .await?;
                    let messages = transcript
                        .messages
                        .iter()
                        .map(|message| CitedMessageLite {
                            tag: message.tag.clone(),
                            ts_label: message.ts_label.clone(),
                            author: message.author.clone(),
                            text: message.text.clone(),
                            chunk_id: message.chunk_id,
                            channel_id: message.channel_id.clone(),
                            thread_ts: message.thread_ts.clone(),
                        })
                        .collect::<Vec<_>>();
                    Ok(PreparedPromptLite {
                        mode: qa_mode.as_str().to_string(),
                        system: format!(
                            "{}\n\nCitation rules: cite messages as [M1], [M2], … using ONLY \
                             the tags present in the <slack_transcript> block. Never invent tags.",
                            QaMode::system_instructions(qa_mode)
                        ),
                        user: format!(
                            "{}\n\n{}\n\nAnswer with [Mx] citations.",
                            QaMode::user_framing(qa_mode, &query),
                            transcript.framed
                        ),
                        max_tag: transcript.max_tag,
                        messages,
                        workspace_id,
                    })
                })
            });
        let finalize: crate::core::shared_services::answer_bridge::FinalizeAnswerFn = Arc::new(
            move |max_tag: usize, raw: &str| {
                let verifier = verifier.clone();
                let raw = raw.to_string();
                Box::pin(async move {
                    match verifier {
                        Some(verifier) => {
                            let verification = (verifier.verify)(&raw, max_tag).await;
                            AnswerLite {
                                text: verification.text,
                                invalid_tags: verification.invalid_tags,
                                stripped: verification.stripped,
                            }
                        }
                        None => AnswerLite {
                            text: raw,
                            invalid_tags: Vec::new(),
                            stripped: 0,
                        },
                    }
                })
            },
        );
        publish_answer_pipeline(prepare, finalize);
        info!(module = self.manifest().id, "QA manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "QA manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "QA manager toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for QaManager {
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
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::module_registry::DomainCapability;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use crate::features::qa::shared::StubEngine;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("slackmem-qa-test-{}-{n}", std::process::id()))
    }

    /// Test-only verifier child (downcastable capability claim) — the
    /// removability-first pattern: no import of the removable child.
    struct FakeVerifierModule;

    static FAKE_MANIFEST: ModuleManifest = ModuleManifest {
        id: "qa.citation_verifier",
        name: "Fake Verifier",
        version: "1.0.0",
        kind: crate::core::module_registry::ModuleKind::Subfeature,
        parent: Some("qa"),
        entry_struct: "FakeVerifierModule",
        build_enabled: true,
        runtime_enabled_by_default: true,
        removable: true,
        mandatory_deps: &[],
        optional_deps: &[],
        provides: &["qa.citation_verifier"],
        ui_slots: &[],
    };

    #[async_trait::async_trait]
    impl FeatureModule for FakeVerifierModule {
        fn manifest(&self) -> &'static ModuleManifest {
            &FAKE_MANIFEST
        }

        fn migrations(&self) -> Vec<ModuleMigration> {
            Vec::new()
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
            // REMOVABILITY-FIRST: the fake is fully self-contained — canned
            // transcript + the SHARED verifier logic. It imports NOTHING
            // from the removable citation_verifier subfeature, so the
            // removal matrix stays green (the P2-07 rule, re-learned here).
            Some(Arc::new(CitationVerifierHandle {
                build_transcript: Arc::new(|_workspace_id, chunk_ids, date_labels| {
                    let chunk_ids = chunk_ids.to_vec();
                    let date_labels = date_labels.to_vec();
                    Box::pin(async move {
                        let messages = chunk_ids
                            .iter()
                            .enumerate()
                            .map(|(index, id)| crate::features::qa::shared::TaggedMessage {
                                tag: format!("M{}", index + 1),
                                ts_label: date_labels
                                    .get(index)
                                    .map(|(_, label)| label.clone())
                                    .unwrap_or_default(),
                                author: "test".to_string(),
                                text: format!("message for chunk {id}"),
                                chunk_id: *id,
                                channel_id: "C01PLAT01".to_string(),
                                thread_ts: None,
                            })
                            .collect::<Vec<_>>();
                        let rows = messages
                            .iter()
                            .map(|message| {
                                format!(
                                    "[{}] {} @{}: {}",
                                    message.tag, message.ts_label, message.author, message.text
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        Ok(crate::features::qa::shared::Transcript {
                            framed: format!("<slack_transcript>\n{rows}\n</slack_transcript>"),
                            max_tag: messages.len(),
                            messages,
                        })
                    })
                }),
                verify: Arc::new(|answer: &str, max_tag: usize| {
                    let answer = answer.to_string();
                    Box::pin(async move {
                        crate::features::qa::shared::verify_answer(&answer, max_tag)
                    })
                }),
                stream_scanner: Arc::new(|max_tag| {
                    Box::pin(async move {
                        crate::features::qa::shared::CitationStream::new(max_tag)
                    })
                }),
            }) as Arc<dyn DomainCapability>)
        }
    }

    /// The core retrieval slot is a PROCESS-GLOBAL static: under the full
    /// suite every feature test bootstraps its own instance and each
    /// search-manager start overwrites the slot. Serialize the
    /// publish→capture window so a hub always captures ITS OWN
    /// instance's pipeline (later publishes don't matter — the capture
    /// clones the closure).
    static SLOT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    async fn boot() -> (
        ModuleContext,
        Arc<crate::core::shared_services::database_host::DatabaseHost>,
        QaManager,
    ) {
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
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        // Critical section: this instance's search-manager start publishes
        // ITS pipeline; the hub must capture exactly that one.
        let guard = SLOT_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        registry.start_all(&ctx).await.expect("modules start");
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        let host = ctx.database_host_slot.get().cloned().expect("host");

        let mut hub = QaManager::new();
        hub.init(&ctx).await.expect("init");
        drop(guard);
        let child = FakeVerifierModule;
        hub.attach_child(Box::new(child)).expect("attach");
        (ctx, host, hub)
    }

    fn seed(host: &Arc<crate::core::shared_services::database_host::DatabaseHost>) {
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
                    '[11:15] @alex.rivera: rollout started\n[11:16] @sarah.chen: acknowledged',
                    1761000000000, 1761000000000, 'hash1', '0')",
                [],
            )?;
            Ok(())
        })
        .expect("seed");
    }

    #[test]
    fn manifest_matches_generated_static() {
        let manager = QaManager::new();
        assert_eq!(manager.manifest().id, "qa");
        assert_eq!(manager.manifest().entry_struct, "QaManager");
        assert!(
            manager.manifest().provides.contains(&"qa.answer"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert!(manager.migrations().is_empty());
    }

    #[tokio::test]
    async fn prepare_prompt_frames_transcript_and_mode() {
        let (_ctx, host, hub) = boot().await;
        seed(&host);
        // The REAL search pipeline flows through the core bridge (the
        // search manager published it during start_all): the seeded chunk
        // matches the query via FTS.

        let prompt = hub
            .prepare_prompt("T08ACME99", "did the rollout finish?", "decisions")
            .await
            .expect("prompt");
        assert_eq!(prompt.mode, "decisions");
        assert!(prompt.system.contains("DECISIONS"));
        assert!(prompt.system.contains("Citation rules"));
        assert!(prompt.user.contains("<slack_transcript>"));
        assert!(prompt
            .user
            .contains("[M1] 2025-10-20 @test: message for chunk 1"));
        assert!(!prompt.user.contains("[M2]"));
        assert!(prompt.user.contains("did the rollout finish?"));
        assert_eq!(prompt.transcript.max_tag, 1);
    }

    #[tokio::test]
    async fn answer_pipeline_strips_invalid_citations() {
        let (_ctx, host, mut hub) = boot().await;
        seed(&host);
        hub.with_engine(EngineHandle(Arc::new(StubEngine)));

        let verification = hub
            .answer("T08ACME99", "did the rollout finish?", "ask")
            .await
            .expect("answer");
        // StubEngine echoes [M1] (valid) + [M999] (invalid, stripped).
        assert!(verification.text.contains("[M1]"));
        assert!(!verification.text.contains("[M999]"));
        assert_eq!(verification.invalid_tags, vec!["[M999]".to_string()]);
        assert_eq!(verification.stripped, 1);
    }

    #[tokio::test]
    async fn without_engine_answers_report_unavailable() {
        let (_ctx, _host, hub) = boot().await;
        let err = hub
            .answer("T08ACME99", "anything", "ask")
            .await
            .expect_err("no engine");
        assert!(matches!(err, QaError::EngineUnavailable));
    }

    #[tokio::test]
    async fn streaming_scanner_flows_through_the_manager() {
        let (_ctx, _host, hub) = boot().await;
        let mut scanner = hub
            .stream_scanner(3)
            .await
            .expect("scanner via verifier child");
        let out = scanner.feed("per [M2] plus [M99]");
        assert_eq!(out, "per [M2] plus ");
        assert_eq!(scanner.stripped(), 1);
    }

    #[tokio::test]
    async fn retrieval_with_no_hits_yields_an_empty_transcript() {
        let (_ctx, _host, hub) = boot().await;
        // The bridge is live (search published at start_all) but this
        // workspace has no chunks: qa degrades to the empty-transcript
        // prompt (PSD graceful fallback).
        let prompt = hub
            .prepare_prompt("T08ABSENT", "anything unmatched", "ask")
            .await
            .expect("prompt");
        assert_eq!(prompt.transcript.max_tag, 0);
    }
}
