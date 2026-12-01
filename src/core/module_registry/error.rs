//! Module registry error type (PSD 4.1).

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ModuleError {
    #[error("module init failed: {0}")]
    Init(String),
    #[error("module start failed: {0}")]
    Start(String),
    #[error("module stop failed: {0}")]
    Stop(String),
    #[error("module enable transition failed: {0}")]
    Enable(String),
    #[error("module '{module}' declares mandatory dependency '{dep}' which is missing or disabled")]
    DependencyMissing {
        /// The consumer module ID.
        module: String,
        /// The missing dependency ID.
        dep: String,
    },
    #[error("circular dependency detected involving module '{0}'")]
    CircularDependency(String),
    #[error("duplicate child module '{id}' attached to a manager")]
    DuplicateChild {
        /// The duplicated child module ID.
        id: &'static str,
    },
    #[error("module '{module}' is not present in the registry")]
    NotFound {
        /// The unknown module ID.
        module: String,
    },
    #[error("config update failed: {0}")]
    Config(#[from] crate::core::shared_services::config::ConfigError),
    #[error("config persistence failed: {0}")]
    Io(#[from] std::io::Error),
}
