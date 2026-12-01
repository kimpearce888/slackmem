//! Shared context handed to every module at lifecycle time (PSD 4.4).

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::RwLock;

use std::sync::OnceLock;

use crate::core::communication::EventBus;
use crate::core::shared_services::config::SlackMemConfig;
use crate::core::shared_services::database_host::DatabaseHost;
use crate::core::shared_services::paths::AppPaths;
use crate::core::shared_services::secrets::SecretStore;

/// Cloneable handle to the core shared services for one application instance.
///
/// Modules never touch each other's internals — they read/write their own
/// `[modules."<id>"]` config table, their own secrets and publish/subscribe
/// on the typed event bus through this context (PSD 4.2/4.4).
#[derive(Clone)]
pub struct ModuleContext {
    /// Resolved XDG directories and canonical artifact paths.
    pub paths: Arc<AppPaths>,
    /// Modular configuration store (PSD 5.2). Each module owns its
    /// `[modules."<id>"]` table exclusively.
    pub config: Arc<RwLock<SlackMemConfig>>,
    /// Linux Secret Service wrapper (PSD 5.3).
    pub secrets: Arc<dyn SecretStore>,
    /// Typed cross-feature event bus (PSD 4.2).
    pub events: EventBus,
    /// Typed UI-command channel (PSD 4.2, `P3-04`): the Search view
    /// publishes `SearchRequested`/`OpenThreadDrawer` into the tree.
    pub commands: crate::core::communication::CommandBus,
    /// `config.toml` location for registry persistence; `None` in tests.
    pub config_path: Option<PathBuf>,
    /// Composition-root slot for the SQLCipher DatabaseHost (PSD 4.4): the
    /// storage subfeature fills it when the host is discovered (see
    /// `core::application::run_database_migrations`); persistence features
    /// (collection onwards) read it lazily at write time. `Arc<OnceLock>`
    /// keeps the slot cloneable into every module without lifecycle-order
    /// coupling between features.
    pub database_host_slot: Arc<OnceLock<Arc<DatabaseHost>>>,
}
