//! `indexing` — Thread-Atomic Chunking feature manager (PSD 6.2 shared
//! layer, tasks.json `P3-01`).
//!
//! Registers the `chunks` / `chunk_messages` schema as a versioned
//! migration (applied through the P2-01 composition-root pipeline) and
//! drives the chunker subfeature through the PSD 4.1 capability handle:
//! `index_channel` produces hash-deduped chunks, `handle_mutation`
//! invalidates + re-chunks on edits/deletes, and every successful pass
//! publishes `SearchEvent::ChunksIndexed` on the typed bus (PSD 4.2).

use std::sync::Arc;

use tracing::info;

use crate::core::communication::{AppEvent, CollectionEvent, SearchEvent};
use crate::core::module_registry::{
    FeatureManager, FeatureModule, ManagerCore, ModuleContext, ModuleError, ModuleManifest,
    ModuleMigration,
};

use super::shared::schema::CHUNKS_SCHEMA_V1;
use super::shared::ChunkerHandle;

/// Indexing failure surfaced to callers (search wiring, P3-02+).
#[derive(Debug, thiserror::Error)]
pub enum IndexingError {
    /// No DatabaseHost in the composition-root slot yet.
    #[error("database host unavailable (storage feature disabled or migrations not run)")]
    HostUnavailable,
    /// The chunker subfeature is not attached.
    #[error("indexing.chunker is not attached")]
    ChunkerUnavailable,
    /// Pipeline failure.
    #[error(transparent)]
    Pipeline(#[from] crate::core::module_registry::ModuleError),
}

/// The indexing feature manager.
pub struct IndexingManager {
    children: ManagerCore,
    /// Composition-root DatabaseHost slot (filled by
    /// `run_database_migrations`); captured at `init`.
    database_host_slot: Arc<
        std::sync::OnceLock<Arc<crate::core::shared_services::database_host::DatabaseHost>>,
    >,
    /// Typed event bus for `SearchEvent` publication (PSD 4.2).
    events: crate::core::communication::EventBus,
}

impl IndexingManager {
    pub fn new() -> Self {
        Self {
            children: ManagerCore::new(),
            database_host_slot: Arc::new(std::sync::OnceLock::new()),
            events: crate::core::communication::EventBus::default(),
        }
    }

    fn chunker_handle(&self) -> Result<ChunkerHandle, IndexingError> {
        for module in self.children.children() {
            if module.manifest().id != "indexing.chunker" {
                continue;
            }
            let capability = module
                .domain_capability()
                .ok_or(IndexingError::ChunkerUnavailable)?;
            let any: Arc<dyn std::any::Any + Send + Sync> = capability;
            return any
                .downcast::<ChunkerHandle>()
                .map(|handle| (*handle).clone())
                .map_err(|_| IndexingError::ChunkerUnavailable);
        }
        Err(IndexingError::ChunkerUnavailable)
    }

    /// Index one channel through the chunker handle and publish
    /// `SearchEvent::ChunksIndexed` with the produced chunk rowids.
    pub async fn index_channel(
        &self,
        workspace_id: &str,
        channel_id: &str,
    ) -> Result<Vec<i64>, IndexingError> {
        let handle = self.chunker_handle()?;
        let chunk_ids = (handle.index_channel)(workspace_id, channel_id)
            .await
            .map_err(|err| {
                IndexingError::Pipeline(crate::core::module_registry::ModuleError::Init(err))
            })?;
        if !chunk_ids.is_empty() {
            self.events.publish(AppEvent::from(SearchEvent::ChunksIndexed {
                chunk_ids: chunk_ids.clone(),
            }));
        }
        Ok(chunk_ids)
    }

    /// Invalidate + re-chunk after an edit/delete and publish the touched
    /// chunk rowids.
    pub async fn handle_mutation(
        &self,
        workspace_id: &str,
        rowid: i64,
        is_deleted: bool,
    ) -> Result<Vec<i64>, IndexingError> {
        let handle = self.chunker_handle()?;
        let chunk_ids = (handle.handle_mutation)(workspace_id, rowid, is_deleted)
            .await
            .map_err(|err| {
                IndexingError::Pipeline(crate::core::module_registry::ModuleError::Init(err))
            })?;
        if !chunk_ids.is_empty() {
            self.events.publish(AppEvent::from(SearchEvent::ChunksIndexed {
                chunk_ids: chunk_ids.clone(),
            }));
        }
        Ok(chunk_ids)
    }

    /// Subscribe to the indexing events (search wiring, P3-02+).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }
}

impl Default for IndexingManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl FeatureModule for IndexingManager {
    fn manifest(&self) -> &'static ModuleManifest {
        &super::MANIFEST_INDEXING
    }

    /// The manager registers the `chunks` schema (PSD 6.2 shared layer).
    fn migrations(&self) -> Vec<ModuleMigration> {
        vec![CHUNKS_SCHEMA_V1]
    }

    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError> {
        self.database_host_slot = Arc::clone(&ctx.database_host_slot);
        self.events = ctx.events.clone();
        info!(
            module = self.manifest().id,
            children = self.children().len(),
            "Indexing manager initialized"
        );
        Ok(())
    }

    async fn start(&mut self, _ctx: &ModuleContext) -> Result<(), ModuleError> {
        // Production wiring: react to ingested messages (backfill,
        // realtime, cache import) by re-chunking the channel; the vector
        // embedder drains pending chunks on its own cadence. Mutations
        // invalidate + purge through the chunker's mutation path.
        let chunker_self = self.chunker_handle().ok();
        let events = self.events.clone();
        let mut rx = events.subscribe();
        let host_slot = Arc::clone(&self.database_host_slot);
        tokio::spawn(async move {
            while let Ok(event) = rx.recv().await {
                let Some(handle) = &chunker_self else {
                    continue;
                };
                match event {
                    AppEvent::Collection(CollectionEvent::MessagesIngested { channel_id, .. }) => {
                        // Single-workspace deployments: resolve the id
                        // from the workspaces table.
                        let Some(workspace) = host_slot.get().and_then(|host| {
                            host.with_connection(|connection| {
                                connection.query_row(
                                    crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL,
                                    [],
                                    |row| row.get::<_, String>(0),
                                )
                            })
                            .ok()
                        }) else {
                            continue;
                        };
                        if let Ok(chunk_ids) =
                            (handle.index_channel)(&workspace, &channel_id).await
                            && !chunk_ids.is_empty()
                        {
                            events.publish(AppEvent::from(SearchEvent::ChunksIndexed {
                                chunk_ids,
                            }));
                        }
                    }
                    AppEvent::Collection(CollectionEvent::MessageMutated {
                        message_id,
                        is_deleted,
                    }) => {
                        let Some(workspace) = host_slot.get().and_then(|host| {
                            host.with_connection(|connection| {
                                connection.query_row(
                                    crate::core::shared_services::database_host::ACTIVE_WORKSPACE_SQL,
                                    [],
                                    |row| row.get::<_, String>(0),
                                )
                            })
                            .ok()
                        }) else {
                            continue;
                        };
                        if let Ok(chunk_ids) =
                            (handle.handle_mutation)(&workspace, message_id, is_deleted).await
                            && !chunk_ids.is_empty()
                        {
                            events.publish(AppEvent::from(SearchEvent::ChunksIndexed {
                                chunk_ids,
                            }));
                        }
                    }
                    _ => {}
                }
            }
        });
        info!(module = self.manifest().id, "Indexing manager started");
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, "Indexing manager stopped");
        Ok(())
    }

    async fn set_enabled(
        &mut self,
        enabled: bool,
        _ctx: &ModuleContext,
    ) -> Result<(), ModuleError> {
        info!(module = self.manifest().id, %enabled, "Indexing manager toggled");
        Ok(())
    }

    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> {
        Some(self)
    }

    fn as_manager_ref(&self) -> Option<&dyn FeatureManager> {
        Some(self)
    }
}

impl FeatureManager for IndexingManager {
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
    use crate::core::application::ApplicationManager;
    use crate::core::module_registry::DomainCapability;
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-indexing-test-{}-{n}",
            std::process::id()
        ))
    }

    /// Test-only chunker child: a stub module whose capability returns a
    /// canned shared handle — proves the manager's downcast + event paths
    /// WITHOUT importing the removable chunker subfeature (PSD 8.2).
    struct FakeChunkerModule {
        rowids: Vec<i64>,
    }

    // The manager resolves children by manifest id — the fake must claim
    // the chunker's id to exercise the same discovery path.
    static FAKE_MANIFEST: ModuleManifest = ModuleManifest {
        id: "indexing.chunker",
        name: "Fake Chunker",
        version: "1.0.0",
        kind: crate::core::module_registry::ModuleKind::Subfeature,
        parent: Some("indexing"),
        entry_struct: "FakeChunkerModule",
        build_enabled: true,
        runtime_enabled_by_default: true,
        removable: true,
        mandatory_deps: &[],
        optional_deps: &[],
        provides: &["indexing.chunker"],
        ui_slots: &[],
    };

    #[async_trait::async_trait]
    impl FeatureModule for FakeChunkerModule {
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
            let rowids = self.rowids.clone();
            let mutation_rowids = self.rowids.clone();
            Some(Arc::new(ChunkerHandle {
                index_channel: Arc::new(move |_workspace, _channel| {
                    let rowids = rowids.clone();
                    Box::pin(async move { Ok(rowids.clone()) })
                }),
                handle_mutation: Arc::new(move |_workspace, _rowid, _deleted| {
                    let rowids = mutation_rowids.clone();
                    Box::pin(async move { Ok(rowids.clone()) })
                }),
            }))
        }
    }

    #[test]
    fn manifest_matches_generated_static() {
        let manager = IndexingManager::new();
        assert_eq!(manager.manifest().id, "indexing");
        assert_eq!(manager.manifest().entry_struct, "IndexingManager");
        assert!(
            manager.manifest().provides.contains(&"indexing.chunks"),
            "generated MANIFEST static must mirror feature.toml capabilities"
        );
        // The manager registers the chunks schema (PSD 6.2).
        let migrations = manager.migrations();
        assert_eq!(migrations.len(), 1);
        assert!(migrations[0].sql.contains("CREATE TABLE IF NOT EXISTS chunks"));
        assert!(migrations[0].sql.contains("vector_indexed_at"));
    }

    #[tokio::test]
    async fn index_channel_downcasts_the_handle_and_publishes_events() {
        let root = unique_root();
        let env = MockEnv::new(&[(
            "HOME",
            root.join("home").to_str().expect("utf8"),
        )]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();

        let mut hub = IndexingManager::new();
        hub.init(&ctx).await.expect("init");
        let mut rx = hub.subscribe();

        let mut child = FakeChunkerModule {
            rowids: vec![42, 43],
        };
        child.init(&ctx).await.expect("child init");
        hub.attach_child(Box::new(child)).expect("attach");

        let chunk_ids = hub
            .index_channel("T08ACME99", "C01PLAT01")
            .await
            .expect("index through handle");
        assert_eq!(chunk_ids, vec![42, 43]);

        // The ChunksIndexed event reached subscribers (PSD 4.2).
        let event = rx.recv().await.expect("event");
        assert!(matches!(
            event,
            AppEvent::Search(SearchEvent::ChunksIndexed { chunk_ids })
                if chunk_ids == vec![42, 43]
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn handle_mutation_routes_through_the_handle_and_publishes() {
        let root = unique_root();
        let env = MockEnv::new(&[(
            "HOME",
            root.join("home").to_str().expect("utf8"),
        )]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();

        let mut hub = IndexingManager::new();
        hub.init(&ctx).await.expect("init");
        let mut rx = hub.subscribe();

        let mut child = FakeChunkerModule { rowids: vec![7] };
        child.init(&ctx).await.expect("child init");
        hub.attach_child(Box::new(child)).expect("attach");

        let touched = hub
            .handle_mutation("T08ACME99", 123, false)
            .await
            .expect("mutation");
        assert_eq!(touched, vec![7]);

        let event = rx.recv().await.expect("event");
        assert!(matches!(
            event,
            AppEvent::Search(SearchEvent::ChunksIndexed { chunk_ids })
                if chunk_ids == vec![7]
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn index_without_chunker_reports_unavailable() {
        let root = unique_root();
        let env = MockEnv::new(&[(
            "HOME",
            root.join("home").to_str().expect("utf8"),
        )]);
        let manager = ApplicationManager::bootstrap_from(
            &env,
            Some(Arc::new(InMemorySecretStore::new())),
        )
        .await
        .expect("bootstrap");
        let ctx = manager.module_context();
        let mut hub = IndexingManager::new();
        hub.init(&ctx).await.expect("init");
        let err = hub
            .index_channel("T08ACME99", "C01PLAT01")
            .await
            .expect_err("no chunker child");
        assert!(matches!(err, IndexingError::ChunkerUnavailable));
        let _ = std::fs::remove_dir_all(&root);
    }
}
