//! `storage.sqlite_store` services — thin re-export of the core
//! DatabaseHost (PSD 4.4 lists the type among the core shared services;
//! the storage feature owns its LIFECYCLE — see `module.rs`).
//!
//! Keeping the type in `core::shared_services` preserves feature
//! removability (PSD 8.2): the composition root and sibling features
//! reference `core::shared_services::database_host` without a
//! cross-feature import, while this subfeature configures and exposes it
//! via the PSD 4.1 capability mechanism.

pub use crate::core::shared_services::database_host::{
    DatabaseHost, DatabaseHostHandle, StorageError, BASELINE_BOOKKEEPING_SQL, BASELINE_MIGRATION,
    ensure_master_key,
};
