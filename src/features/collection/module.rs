//! `collection` — Slack collection feature manager (PSD 6.1, tasks.json
//! `P2-02`).
//!
//! Registers the core Slack SQLite tables as a versioned migration (the
//! composition-root migration pipeline from P2-01 applies them), exposes
//! the idempotent repository writers from the shared layer to attached
//! ingestion subfeatures, and publishes [`CollectionEvent`]s on the typed
//! event bus after every successful write batch (PSD 4.2).
//!
//! Writes route through the core DatabaseHost discovered via the
//! composition-root slot (`ModuleContext::database_host_slot`) — the
//! storage feature owns the connection; collection never touches it
//! directly (PSD 4.4 layering).

use std::sync::Arc;

use tracing::info;

use crate::core::communication::{AppEvent, CollectionEvent};
use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};
use crate::core::shared_services::database_host::DatabaseHost;


use super::shared::dto::SlackMessage;
use super::shared::schema::SLACK_SCHEMA_V1;

/// Persistence-domain failure surfaced to ingestion subfeatures.
#[derive(Debug, thiserror::Error)]
pub enum CollectionError {
    /// No DatabaseHost in the composition-root slot yet (storage missing
    /// or migrations never ran).
    #[error("database host unavailable (storage feature disabled or migrations not run)")]
    HostUnavailable,
    /// Repository/SQLite failure.
    #[error(transparent)]
    Repo(#[from] super::shared::repo::RepoError),
}

/// The collection feature manager.
pub struct CollectionManager {
    children: ManagerCore,
    /// Composition-root DatabaseHost slot (filled by
    /// `run_database_migrations`); captured at `init`.
    database_host_slot: Arc<std::sync::OnceLock<Arc<DatabaseHost>>>,
    /// Typed event bus for `CollectionEvent` publication (PSD 4.2).
    events: crate::core::communication::EventBus,
}

impl CollectionManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            events: crate::core::communication::EventBus::default(),
        }
    }

    /// The active DatabaseHost (lazily resolved — the storage feature may
    /// attach before or after this manager at init time).
    pub fn database_host(&self) -> Result<Arc<DatabaseHost>, CollectionError> {
        self.database_host_slot
            .get()
            .cloned()
            .ok_or(CollectionError::HostUnavailable)
    }

    /// Idempotent history-page ingest: writes the page through the shared
    /// repository and publishes `MessagesIngested` on the event bus.
    /// Returns the count of touched message rows.
    pub async fn ingest_history_page(
        &self,
        workspace_id: &str,
        channel_id: &str,
        messages: &[SlackMessage],
        checkpoint_cursor: Option<&str>,
    ) -> Result<u64, CollectionError> {
        let host = self.database_host()?;
        let repository = super::shared::repo::SlackRepository::new(&host);
        let rowids = repository.upsert_messages(workspace_id, channel_id, messages)?;
        repository.save_sync_checkpoint(
            workspace_id,
            channel_id,
            "history_backfill",
            messages.first().map(|message| message.ts.as_str()),
            messages.last().map(|message| message.ts.as_str()),
            checkpoint_cursor,
        )?;

        self.events.publish(AppEvent::from(CollectionEvent::MessagesIngested {
            channel_id: channel_id.to_string(),
            message_ids: rowids,
        }));
        Ok(messages.len() as u64)
    }

    /// Publish a mutation event after a realtime edit/tombstone
    /// (`message_id` = the SQLite rowid, PSD 4.2 contract).
    pub fn publish_mutation(&self, message_id: i64, is_deleted: bool) {
        self.events
            .publish(AppEvent::from(CollectionEvent::MessageMutated {
                message_id,
                is_deleted,
            }));
    }

    /// Subscribe to the collection events (for search/intelligence wiring
    /// and tests).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }
}

impl Default for CollectionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for CollectionManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_COLLECTION
    }

    /// The manager registers the CORE Slack tables (PSD 6.1) — the
    /// composition-root pipeline applies them through the DatabaseHost.
    fn migrations(&self) -> Vec<ModuleMigration> {
        vec![SLACK_SCHEMA_V1]
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        info!(
            module = self.manifest().id,
            children = self.children().len(),
            "Collection manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Collection manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Collection manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Collection manager toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for CollectionManager {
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
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-collection-test-{}-{n}",
            std::process::id()
        ))
    }

    async fn bootstrapped_ctx() -> (std::path::PathBuf, ModuleContext) {
        let root = unique_root();
        let home = root.to_str().expect("utf8 root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        (root, manager.module_context())
    }

    #[test]
    fn manifest_matches_generated_static() {
        let manager = CollectionManager::new();
        assert_eq!(manager.manifest().id, "collection");
        assert_eq!(manager.manifest().entry_struct, "CollectionManager");
        assert!(manager.manifest().provides.contains(&"collection.events"));
        // The manager registers the CORE Slack tables (PSD 6.1).
        let migrations = manager.migrations();
        assert_eq!(migrations.len(), 1);
        assert_eq!(migrations[0].version, 1);
        for table in [
            "workspaces",
            "channels",
            "users",
            "messages",
            "reactions",
            "sync_state",
            "thread_sync_queue",
        ] {
            assert!(
                migrations[0].sql.contains(&format!("CREATE TABLE IF NOT EXISTS {table}")),
                "schema must create {table}"
            );
        }
        assert!(
            migrations[0].sql.contains("idx_messages_channel_ts"),
            "composite indexes ride the migration"
        );
    }

    #[tokio::test]
    async fn ingest_page_writes_rows_publishes_event_and_checkpoints() {
        let (root, ctx) = bootstrapped_ctx().await;
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        registry.start_all(&ctx).await.expect("modules start");
        // The migration run fills the DatabaseHost slot (P2-01 pipeline).
        run_database_migrations(&registry, &ctx)
            .await
            .expect("migrations");

        // Construct the manager directly and capture the SHARED slot from
        // the context (the registry's collection instance and this one see
        // the same host because the slot is one Arc).
        use crate::core::module_registry::FeatureModule as _;
        let mut manager = CollectionManager::new();
        manager.init(&ctx).await.expect("init");
        manager.start(&ctx).await.expect("start");

        let mut rx = manager.subscribe();

        let page = vec![
            SlackMessage {
                ts: "1760440500.000200".to_string(),
                text: "Update on caching for Project Phoenix".to_string(),
                user: Some("U01ALEX01".to_string()),
                thread_ts: None,
                ..Default::default()
            },
            SlackMessage {
                ts: "1760440600.000300".to_string(),
                text: "Thread reply".to_string(),
                user: Some("U03DEVON3".to_string()),
                thread_ts: Some("1760440500.000200".to_string()),
                ..Default::default()
            },
        ];

        // TWICE: idempotency through the full manager path.
        assert_eq!(
            manager
                .ingest_history_page("W1", "C01PLAT01", &page, Some("cursor-1"))
                .await
                .expect("ingest 1"),
            2
        );
        assert_eq!(
            manager
                .ingest_history_page("W1", "C01PLAT01", &page, Some("cursor-1"))
                .await
                .expect("ingest 2"),
            2,
            "re-ingestion must not duplicate"
        );

        // The MessagesIngested event reached subscribers (PSD 4.2).
        let event = rx.recv().await.expect("event");
        assert!(matches!(
            event,
            AppEvent::Collection(CollectionEvent::MessagesIngested { channel_id, message_ids })
                if channel_id == "C01PLAT01" && message_ids.len() == 2
        ));

        // Rows + checkpoint landed in the real database.
        let host = manager.database_host().expect("host");
        let repository =
            crate::features::collection::shared::repo::SlackRepository::new(&host);
        assert_eq!(repository.message_count("W1", "C01PLAT01").expect("count"), 2);
        host.with_connection(|connection| {
            let cursor: String = connection.query_row(
                "SELECT cursor FROM sync_state
                 WHERE workspace_id = 'W1' AND channel_id = 'C01PLAT01'
                   AND kind = 'history_backfill'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(cursor, "cursor-1");
            Ok(())
        })
        .expect("checkpoint assertion");

        registry.stop_all().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn ingest_without_host_reports_host_unavailable() {
        // No migrations run → the slot stays empty → the ingest fails
        // loudly instead of silently dropping the page.
        let (root, _ctx) = bootstrapped_ctx().await;
        let manager = CollectionManager::new();
        let page = vec![SlackMessage {
            ts: "1.2".to_string(),
            ..Default::default()
        }];
        let err = manager
            .ingest_history_page("W1", "C1", &page, None)
            .await
            .expect_err("no host");
        assert!(matches!(err, CollectionError::HostUnavailable));
        let _ = std::fs::remove_dir_all(&root);
    }
}
