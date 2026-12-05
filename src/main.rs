//! SlackMem — local-first, API-less AI Slack memory & knowledge platform for Linux.
//!
//! Entry point (PSD section 4 / tasks.json `P1-01`–`P1-03`): boots the core
//! application services (XDG paths, modular config store, Secret Service
//! wrapper), builds the recursively discovered module registry, runs the
//! shared lifecycle and then hands the slot ledger to the Relm4/GTK4 GUI
//! shell (PSD 4.3). `SLACKMEM_HEADLESS=1` skips the shell for CI smoke runs
//! and the recursive removal matrix; the module registry is stopped on
//! window close in both paths.

// Error enums intentionally embed rich diagnostics (std::io, toml, oo7
// errors); boxing every variant would needlessly complicate matching in
// feature modules. Clippy's 128-byte result_large_err threshold is a lint
// tuned for library crates, not for an application's internal fallible APIs.
#![allow(clippy::result_large_err)]

mod core;

// Auto-discovered feature tree + `build_module_tree()` (build.rs codegen,
// PSD 3.2). Never register modules by hand here.
include!(concat!(env!("OUT_DIR"), "/generated_registry.rs"));

use tracing::{error, info, warn};

use crate::core::application::ApplicationManager;
use crate::core::application::gui_shell::ShellPlan;
use crate::core::module_registry::ModuleRegistry;

/// Everything the GUI/shutdown phase needs from a completed core boot.
struct CoreSession {
    /// Keeps the shared services (paths/config/secrets `Arc`s) alive for the
    /// whole run.
    _manager: ApplicationManager,
    /// Discovered module tree; stopped in reverse topological order on exit.
    registry: ModuleRegistry,
    /// PSD 4.3 slot mounting plan for the GUI shell.
    plan: ShellPlan,
    /// Shared UI-command bus; handed to the GUI shell as the endpoint of
    /// `UiCommand::OpenThreadDrawer` (PSD 4.2 bridge).
    commands: crate::core::communication::CommandBus,
}

/// Bootstrap the core services, run the module lifecycle to `start`ed state
/// and collect the UI slot ledger (PSD 4.4/4.1/4.3).
///
/// Returns the process exit code instead of an error type: the caller exits
/// immediately on failure and the rich diagnostics are already logged.
async fn bootstrap_session() -> Result<CoreSession, i32> {
    let manager = match ApplicationManager::bootstrap().await {
        Ok(manager) => manager,
        Err(err) => {
            error!(%err, "SlackMem bootstrap failed");
            return Err(1);
        }
    };

    // Provision (or fetch) the SQLCipher master key so the storage feature
    // (P2-01) can open `memory.db` on first attach.
    let master_key_ready = match manager.ensure_master_key().await {
        Ok(_) => true,
        Err(err) => {
            warn!(%err, "master key provisioning failed; storage features will refuse to attach");
            false
        }
    };

    let ctx = manager.module_context();
    let mut registry = build_module_tree();

    let boot_result = async {
        registry.init_all(&ctx).await?;
        registry.start_all(&ctx).await?;
        // PSD 4.4: versioned cross-module migrations through the storage
        // DatabaseHost (idempotent; counts newly applied versions).
        let applied = crate::core::application::run_database_migrations(&registry, &ctx).await?;
        info!(
            migrations_applied = applied,
            "database migrations up to date"
        );
        Ok::<(), crate::core::module_registry::ModuleError>(())
    }
    .await;

    match boot_result {
        Ok(()) => {
            let ledger = registry.collect_ui_slots(&ctx).await;
            let plan = ShellPlan::build(&ledger);
            info!(
                config_path = %manager.config_path().display(),
                data_dir = %manager.paths.data_dir.display(),
                discovered_modules = registry.len(),
                configured_modules = ctx.config.read().await.modules.len(),
                secrets_backend = %manager.secrets_backend,
                master_key_ready,
                nav_pages = plan.nav.len(),
                status_pills = plan.status_pills.len(),
                drawer_pages = plan.drawer.len(),
                preference_pages = plan.preference_pages.len(),
                onboarding_modal = plan.onboarding.is_some(),
                "SlackMem core services ready"
            );
            Ok(CoreSession {
                _manager: manager,
                registry,
                plan,
                commands: ctx.commands.clone(),
            })
        }
        Err(err) => {
            error!(%err, "module registry startup failed");
            Err(1)
        }
    }
}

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

    match runtime.block_on(bootstrap_session()) {
        Ok(mut session) => {
            if std::env::var_os("SLACKMEM_HEADLESS").is_some() {
                // CI / removal-matrix path: everything above is the test
                // surface, no display required.
                info!("headless run requested: skipping GUI shell");
                runtime.block_on(session.registry.stop_all());
                runtime.shutdown_timeout(std::time::Duration::from_secs(5));
                std::process::exit(0);
            }

            // Blocks in the glib main loop until the window closes (or the
            // `SLACKMEM_GUI_SMOKE_SECS` auto-quit fires under a headless GDK
            // backend). The tokio runtime keeps driving module tasks (event
            // bus consumers, websocket sync, …) on its worker threads.
            info!("launching GUI shell");
            let gui_result = core::application::gui_shell::run_shell(
                session.plan,
                session.commands,
            );

            runtime.block_on(session.registry.stop_all());
            info!("SlackMem shut down cleanly");
            runtime.shutdown_timeout(std::time::Duration::from_secs(5));
            if let Err(err) = gui_result {
                error!(
                    %err,
                    "GUI shell could not start (no usable GDK backend/display); \
                     set SLACKMEM_HEADLESS=1 for headless runs"
                );
                std::process::exit(1);
            }
            std::process::exit(0);
        }
        Err(exit_code) => {
            runtime.shutdown_timeout(std::time::Duration::from_secs(5));
            std::process::exit(exit_code);
        }
    }
}
