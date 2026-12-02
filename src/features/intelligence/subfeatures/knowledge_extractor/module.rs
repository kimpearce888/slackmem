//! `intelligence.knowledge_extractor` — structured knowledge extraction
//! subfeature (PSD 7, tasks.json `P5-02`).
//!
//! Owns the `knowledge_items` bitemporal table and the extraction
//! worker: settled threads (P5-01 filter) → JSON-schema prompt →
//! [`ExtractionClient`] (core LLM stream bridge) → strict validation
//! (4 kinds, ≥0.75 confidence floor, evidence_message_ts provenance via
//! `chunk_messages`) → cosine superseding (> 0.80, same kind) →
//! persistence. Verified against the PSD fixture
//! `fixtures/llm_servers/structured_extraction_response.json`.

use std::sync::Arc;

use tracing::info;

use crate::core::module_registry::{
    DomainCapability, FeatureModule, ModuleContext, ModuleError, ModuleManifest, ModuleMigration,
};
use crate::core::shared_services::database_host::DatabaseHost;

pub mod services;

use services::client::{BridgeClient, ExtractionClient};
use crate::features::intelligence::shared::ExtractorHandle;
use services::supersede::{Embedder, LocalHashEmbedder};
use services::worker::scan_thread;

/// The knowledge extractor subfeature module.
pub struct KnowledgeExtractorModule {
    /// Composition-root DatabaseHost slot (resolved LAZILY).
    database_host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// The LLM boundary (tests inject fixture clients; production uses
    /// the core bridge).
    client: Arc<dyn ExtractionClient>,
    /// The embedding source for superseding.
    embedder: Arc<dyn Embedder>,
}

impl KnowledgeExtractorModule {
    pub fn new() -> Self {
        Self {
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            client: Arc::new(BridgeClient),
            embedder: Arc::new(LocalHashEmbedder),
        }
    }

    /// Test/alternative-engine constructor: swap the client + embedder
    /// (PSD 6.2 engine-boundary pattern).
    pub fn with_engines(
        client: Arc<dyn ExtractionClient>,
        embedder: Arc<dyn Embedder>,
    ) -> Self {
        Self {
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            client,
            embedder,
        }
    }

    /// Run one settled thread through the full pipeline (the manager and
    /// tests drive this; scheduling gates live in P5-01 machinery).
    /// `allowed_kinds` forwards the user's kind toggles (`None` = all).
    pub async fn extract_thread(
        &self,
        workspace_id: &str,
        channel_id: &str,
        thread_ts: &str,
        now_ms: i64,
        allowed_kinds: Option<&[&str]>,
    ) -> Result<services::worker::ScanOutcome, String> {
        let host = self
            .database_host_slot
            .get()
            .cloned()
            .ok_or_else(|| "database host unavailable".to_string())?;
        scan_thread(
            &host,
            self.client.as_ref(),
            self.embedder.as_ref(),
            workspace_id,
            channel_id,
            thread_ts,
            now_ms,
            allowed_kinds,
        )
        .await
    }
}

impl Default for KnowledgeExtractorModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for KnowledgeExtractorModule {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_INTELLIGENCE_KNOWLEDGE_EXTRACTOR
    }

    fn migrations(&self) -> Vec<ModuleMigration> {
        vec![
            ModuleMigration {
                version: 1,
                sql: crate::features::intelligence::shared::knowledge_store::MIGRATION_SQL,
            },
            ModuleMigration {
                version: 2,
                sql: crate::features::intelligence::shared::knowledge_store::MIGRATION_V2_SQL,
            },
        ]
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        info!(
            module = self.manifest().id,
            "knowledge extractor initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "knowledge extractor started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "knowledge extractor stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "knowledge extractor toggled");
        Ok(())
    }

    fn domain_capability(&self) -> Option<Arc<dyn DomainCapability>> {
        // The capability carries the module itself (Arc'd engines) so the
        // manager can drive scans without importing internals. The host
        // slot pointer rides along — a fresh empty slot here would strand
        // every capability-driven scan with "database host unavailable".
        let mut module = Self::with_engines(
            Arc::clone(&self.client),
            Arc::clone(&self.embedder),
        );
        module.database_host_slot = Arc::clone(&self.database_host_slot);
        Some(Arc::new(ExtractorHandle {
            runner: Arc::new(module),
        }) as Arc<dyn DomainCapability>)
    }
}

/// The shared runner: accepted-count projection over the full pipeline.
#[async_trait::async_trait]
impl crate::features::intelligence::shared::ExtractRunner for KnowledgeExtractorModule {
    async fn extract_thread(
        &self,
        workspace_id: &str,
        channel_id: &str,
        thread_ts: &str,
        now_ms: i64,
        allowed_kinds: Option<&[&str]>,
    ) -> Result<usize, String> {
        let outcome = KnowledgeExtractorModule::extract_thread(
            self,
            workspace_id,
            channel_id,
            thread_ts,
            now_ms,
            allowed_kinds,
        )
        .await?;
        Ok(outcome.accepted.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use crate::features::intelligence::subfeatures::knowledge_extractor::module::services::client::FixtureTestClient;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn manifest_matches_generated_static() {
        let module = KnowledgeExtractorModule::new();
        assert_eq!(module.manifest().id, "intelligence.knowledge_extractor");
        assert_eq!(module.manifest().parent, Some("intelligence"));
        assert!(
            module
                .manifest()
                .provides
                .contains(&"intelligence.knowledge_extractor"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        assert_eq!(module.migrations().len(), 2);
        assert!(module.migrations()[0].sql.contains("CREATE TABLE IF NOT EXISTS knowledge_items"));
        assert!(module.migrations()[1].sql.contains("ADD COLUMN status"));
    }

    async fn boot_with_fixture(
        second_response: Option<String>,
    ) -> (KnowledgeExtractorModule, ModuleContext, String) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slackmem-extract-{}-{n}",
            std::process::id()
        ));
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
        registry.start_all(&ctx).await.expect("modules start");
        run_database_migrations(&registry, &ctx).await.expect("migrations");

        // Seed the postgres thread from the Slack reply fixture (the
        // same messages the PSD extraction fixture cites): chunks +
        // chunk_messages provenance rows.
        let host = ctx.database_host_slot.get().cloned().expect("host");
        let replies = parse_reply_fixture();
        host.with_connection(|connection| {
            connection.execute(
                "INSERT OR IGNORE INTO channels (workspace_id, id, name)
                 VALUES ('T08ACME99', 'C01PGTHRD', 'data-platform')",
                [],
            )?;
            // One thread chunk holding all messages (the P3 chunker
            // would produce this shape).
            let body = replies
                .iter()
                .map(|(_, _, text)| text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            connection.execute(
                "INSERT INTO chunks (workspace_id, channel_id, kind, thread_ts, header, body,
                    start_ts_ms, end_ts_ms, content_hash, indexed_at)
                 VALUES ('T08ACME99', 'C01PGTHRD', 'thread', '1760438400.000100',
                    'Channel: #data-platform | Date: 2025-10-14 | Participants: @alex.rivera, @sarah.chen, @devon.patel, @kenji.watanabe',
                    ?1, 1761000000000, 1761000100000, 'extract-fixture-hash', '0')",
                rusqlite::params![body],
            )?;
            let chunk_id: i64 = connection.last_insert_rowid();
            for (ts, _, _) in &replies {
                connection.execute(
                    "INSERT OR IGNORE INTO chunk_messages (chunk_id, message_ts) VALUES (?1, ?2)",
                    rusqlite::params![chunk_id, ts],
                )?;
            }
            Ok(())
        })
        .expect("seed thread");

        // The extraction fixture as the canned LLM response.
        let fixture = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/llm_servers/structured_extraction_response.json"
        ))
        .expect("PSD fixture");
        let responses: Vec<String> = match second_response {
            Some(second) => vec![fixture, second],
            None => vec![fixture],
        };
        let module = KnowledgeExtractorModule::with_engines(
            Arc::new(FixtureTestClient::new(responses)),
            Arc::new(LocalHashEmbedder),
        );
        (module, ctx, root.to_string_lossy().to_string())
    }

    /// (ts, user, text) from the Slack reply fixture.
    fn parse_reply_fixture() -> Vec<(String, String, String)> {
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/slack/conversations_replies_postgres_thread.json"
        ))
        .expect("reply fixture");
        let doc: serde_json::Value = serde_json::from_str(&raw).expect("fixture json");
        doc.get("messages")
            .and_then(|value| value.as_array())
            .map(|messages| {
                messages
                    .iter()
                    .map(|message| {
                        (
                            message.get("ts").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
                            message.get("user").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
                            message.get("text").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn fixture_scan_accepts_four_drops_the_low_confidence_risk() {
        let (mut module, ctx, root) = boot_with_fixture(None).await;
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");

        let outcome = module
            .extract_thread("T08ACME99", "C01PGTHRD", "1760438400.000100", 1_761_020_000_000, None)
            .await
            .expect("scan");
        assert_eq!(outcome.accepted.len(), 4, "the 0.48 risk is dropped");
        assert_eq!(outcome.rejected.len(), 1);
        assert!(outcome.rejected[0].to_string().contains("0.48"));
        assert_eq!(outcome.superseded.len(), 0);
        assert!(
            outcome
                .accepted
                .iter()
                .all(|item| item.confidence >= 0.75),
            "confidence floor"
        );
        assert!(
            outcome
                .accepted
                .iter()
                .all(|item| !item.evidence_message_ts.is_empty()),
            "provenance on every accepted item"
        );

        // The bitemporal store holds exactly the accepted rows.
        let host = ctx.database_host_slot.get().cloned().expect("host");
        assert_eq!(crate::features::intelligence::shared::knowledge_store::count_all(&host).expect("count"), 4);
        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn rephrased_rescan_supersedes_the_old_decision() {
        // Second scan returns a REPHRASED decision + action item (same
        // substance) — cosine > 0.80 supersedes the first-scan rows.
        let (mut module, ctx, root) = boot_with_fixture(Some(
            r#"{"items":[
                {"item_type":"decision","summary":"Postgres 16 remains through the Q4 freeze; the PG 17 upgrade is scheduled for January 18 after ledger-sync v2.4 ships","status":"open","owner_user_id":"U01ALEX01","confidence":0.97,"evidence_message_ts":["1760440500.000130"],"quote_snippet":"stay on Postgres 16"},
                {"item_type":"action_item","summary":"publish the Q1 Postgres 17 upgrade runbook and staging soak-test checklist by Friday","status":"open","owner_user_id":"U03DEVON3","confidence":0.95,"evidence_message_ts":["1760441400.000140"],"quote_snippet":"publish the runbook"}
            ]}"#.to_string(),
        ))
        .await;
        module.init(&ctx).await.expect("init");
        module.start(&ctx).await.expect("start");

        let first = module
            .extract_thread("T08ACME99", "C01PGTHRD", "1760438400.000100", 1_761_020_000_000, None)
            .await
            .expect("first scan");
        assert_eq!(first.accepted.len(), 4);
        assert_eq!(first.superseded.len(), 0);

        let second = module
            .extract_thread("T08ACME99", "C01PGTHRD", "1760438400.000100", 1_761_030_000_000, None)
            .await
            .expect("second scan");
        assert_eq!(second.accepted.len(), 2);
        assert!(
            !second.superseded.is_empty(),
            "rephrased statements supersede (cosine > 0.80)"
        );

        // Bitemporal audit trail: superseded rows keep valid_from and
        // gain valid_until + superseded_by.
        let host = ctx.database_host_slot.get().cloned().expect("host");
        let history = crate::features::intelligence::shared::knowledge_store::thread_history(
            &host, "T08ACME99", "C01PGTHRD", "1760438400.000100",
        )
        .expect("history");
        let superseded_rows = history
            .iter()
            .filter(|row| row.superseded_by.is_some())
            .count();
        assert!(superseded_rows >= 1, "the trail records the supersede");
        for row in history.iter().filter(|row| row.superseded_by.is_some()) {
            assert_eq!(row.valid_until_ms, Some(1_761_030_000_000));
        }
        module.stop().await.expect("stop");
        let _ = std::fs::remove_dir_all(&root);
    }
}
