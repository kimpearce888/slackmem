//! SlackMem — local-first, API-less AI Slack memory & knowledge platform for Linux.
//!
//! Entry point (PSD section 4 / tasks.json `P1-01`): boots the core application
//! services (XDG paths, modular config store, Secret Service wrapper) and the
//! core application manager. The recursive module registry arrives with `P1-02`
//! and the Relm4/GTK4 shell with `P1-03`; until then the binary performs a
//! headless bootstrap and exits cleanly.

// Error enums intentionally embed rich diagnostics (std::io, toml, oo7
// errors); boxing every variant would needlessly complicate matching in
// feature modules. Clippy's 128-byte result_large_err threshold is a lint
// tuned for library crates, not for an application's internal fallible APIs.
#![allow(clippy::result_large_err)]

mod core;

use tracing::{error, info};

fn main() {
    // Structured logging; secrets are never logged (PSD 5.3 / PRD 7.3).
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .compact()
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");

    let exit_code = runtime.block_on(async {
        match core::application::ApplicationManager::bootstrap().await {
            Ok(manager) => {
                // Provision (or fetch) the SQLCipher master key so the storage
                // feature (P2-01) can open `memory.db` on first attach.
                let master_key_ready = manager.ensure_master_key().await.is_ok();
                info!(
                    config_path = %manager.config_path().display(),
                    data_dir = %manager.paths.data_dir.display(),
                    config_modules = manager.config.modules.len(),
                    secrets_backend = %manager.secrets_backend,
                    master_key_ready,
                    "SlackMem core services ready"
                );
                0
            }
            Err(err) => {
                error!(%err, "SlackMem bootstrap failed");
                1
            }
        }
    });

    runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    std::process::exit(exit_code);
}
