//! Type-erased cache-import handle (PSD 4.1, P2-07).
//!
//! Lives in the feature-level `shared/` (NOT the desktop_cache
//! subfeature) so the collection manager's Slack Sync page can drive the
//! "Import Local Slack Cache" button without statically importing the
//! subfeature — removing `collection.desktop_cache` leaves this file (and
//! the page) intact (PSD 8.2 removability). The subfeature builds the
//! handle around its real pipeline at `init`; absent subfeature = the
//! button surfaces a graceful "not attached" error.

use std::path::Path;
use std::sync::Arc;

/// Offline import summary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportSummary {
    /// Decoded message records (across every discovered workspace file).
    pub messages: usize,
}

/// Type-erased import trigger built by the desktop_cache module.
#[derive(Clone)]
pub struct CacheImportHandle {
    pub run: Arc<
        dyn Fn(&Path) -> futures::future::BoxFuture<'static, Result<ImportSummary, String>>
            + Send
            + Sync,
    >,
}

