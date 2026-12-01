//! SlackMem — local-first, API-less AI Slack memory & knowledge platform for Linux.
//!
//! Entry point (PSD section 4 / tasks.json `P1-01`, `P1-02`): boots the core
//! application services (XDG paths, modular config store, Secret Service
//! wrapper), builds the recursively discovered module registry and runs the
//! shared lifecycle. The Relm4/GTK4 shell attaches in `P1-03`.

// Error enums intentionally embed rich diagnostics (std::io, toml, oo7
// errors); boxing every variant would needlessly complicate matching in
// feature modules. Clippy's 128-byte result_large_err threshold is a lint
// tuned for library crates, not for an application's internal fallible APIs.
#![allow(clippy::result_large_err)]

mod core;

// Auto-discovered feature tree + `build_module_tree()` (build.rs codegen,
// PSD 3.2). Never register modules by hand here.
include!(concat!(env!("OUT_DIR"), "/generated_registry.rs"));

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

                let ctx = manager.module_context();
                let mut registry = build_module_tree();

                let boot_result = async {
                    registry.init_all(&ctx).await?;
                    registry.start_all(&ctx).await?;
                    Ok::<(), core::module_registry::ModuleError>(())
                }
                .await;
                match boot_result {
                    Ok(()) => {
                        let config_modules = ctx.config.read().await.modules.len();
                        info!(
                            config_path = %manager.config_path().display(),
                            data_dir = %manager.paths.data_dir.display(),
                            discovered_modules = registry.len(),
                            configured_modules = config_modules,
                            secrets_backend = %manager.secrets_backend,
                            master_key_ready,
                            "SlackMem core services ready"
                        );
                        registry.stop_all().await;
                        0
                    }
                    Err(err) => {
                        error!(%err, "module registry startup failed");
                        1
                    }
                }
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
