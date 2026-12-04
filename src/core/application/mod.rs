//! Core application bootstrap (PSD 4.4, tasks.json `P1-01`).
//!
//! [`ApplicationManager`] wires the minimal global shared services — XDG
//! paths, the modular `config.toml` store and the Secret Service wrapper —
//! into a single lifecycle owner. Feature modules attach themselves here from
//! `P1-02` onward via the generated module registry; this module contains no
//! feature logic whatsoever.

use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;
use tokio::sync::RwLock;
use tracing::{info, warn};

#[cfg(test)]
pub(crate) mod gtk_test;
pub mod gui_shell;
pub mod ui_slots;

use crate::core::communication::EventBus;
use crate::core::module_registry::{ModuleContext, ModuleError, ModuleMigration, ModuleRegistry};
use crate::core::shared_services::config::{ConfigError, SlackMemConfig};
use std::sync::OnceLock;

use crate::core::shared_services::database_host::{DatabaseHost, DatabaseHostHandle};
use crate::core::shared_services::paths::{AppPaths, EnvLookup, PathsError, ProcessEnv};
use crate::core::shared_services::secrets::{
    DB_MASTER_KEY, InMemorySecretStore, Oo7SecretStore, SecretError, SecretStore, SecretValue,
    SecretsBackend, generate_master_key,
};

#[derive(Debug, Error)]
pub enum ApplicationError {
    #[error(transparent)]
    Paths(#[from] PathsError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Secrets(#[from] SecretError),
    #[error("I/O failure during bootstrap: {0}")]
    Io(#[from] std::io::Error),
}

/// Lifecycle owner of the SlackMem core services (PSD 4.4).
pub struct ApplicationManager {
    /// Resolved XDG directories and canonical artifact paths.
    pub paths: Arc<AppPaths>,
    /// Loaded (or freshly initialized) modular configuration (PSD 5.2).
    pub config: Arc<RwLock<SlackMemConfig>>,
    /// Active secret store (PSD 5.3).
    pub secrets: Arc<dyn SecretStore>,
    /// Which secret backend is actually in use (reported to the UI status
    /// card; never the secret values themselves).
    pub secrets_backend: SecretsBackend,
    /// Absolute path of the active `config.toml`.
    pub config_file: PathBuf,
    /// Composition-root slot the SQLCipher DatabaseHost lands in once the
    /// storage subfeature's capability is discovered (see
    /// `run_database_migrations`); persistence features read it lazily.
    pub database_host_slot: Arc<OnceLock<Arc<DatabaseHost>>>,
}

impl ApplicationManager {
    /// Bootstrap from the real process environment and session keyring.
    pub async fn bootstrap() -> Result<Self, ApplicationError> {
        Self::bootstrap_from(&ProcessEnv, None).await
    }

    /// Fully testable bootstrap: inject an environment source and optionally
    /// override the secret store (tests use [`InMemorySecretStore`]).
    ///
    /// Without an override this tries the Linux Secret Service via `oo7` and
    /// degrades to the in-memory store with a loud warning when no session
    /// keyring is reachable (headless CI) — configuration and search keep
    /// working, matching the PRD's degraded-mode resilience stance.
    pub async fn bootstrap_from(
        env: &dyn EnvLookup,
        secrets_override: Option<Arc<dyn SecretStore>>,
    ) -> Result<Self, ApplicationError> {
        let paths = AppPaths::resolve_from(env)?;
        paths.ensure_created()?;

        let config_path = paths.config_file();
        let first_run = !config_path.exists();
        let config = SlackMemConfig::load(&config_path)?;
        if first_run {
            // Persist the default document immediately so users (and the
            // onboarding flow at P1-03+) always see a canonical file.
            config.save(&config_path)?;
            info!(path = %config_path.display(), "initialized default config.toml");
        }

        let (secrets, secrets_backend) = match secrets_override {
            Some(store) => (store, SecretsBackend::InMemory),
            None => match Oo7SecretStore::open().await {
                Ok(store) => (
                    Arc::new(store) as Arc<dyn SecretStore>,
                    SecretsBackend::LinuxSecretService,
                ),
                Err(err) => {
                    warn!(
                        %err,
                        "Linux Secret Service unreachable; falling back to the in-memory store \
                         (secrets will NOT persist for this session)"
                    );
                    (
                        Arc::new(InMemorySecretStore::new()) as Arc<dyn SecretStore>,
                        SecretsBackend::InMemory,
                    )
                }
            },
        };

        Ok(Self {
            paths: Arc::new(paths),
            config: Arc::new(RwLock::new(config)),
            secrets,
            secrets_backend,
            config_file: config_path,
            database_host_slot: Arc::new(OnceLock::new()),
        })
    }

    /// Absolute path of the active `config.toml` (PSD 5.2).
    pub fn config_path(&self) -> PathBuf {
        self.paths.config_file()
    }

    /// Build the shared [`ModuleContext`] handed to every feature module at
    /// lifecycle time (PSD 4.2/4.4).
    pub fn module_context(&self) -> ModuleContext {
        ModuleContext {
            paths: Arc::clone(&self.paths),
            config: Arc::clone(&self.config),
            secrets: Arc::clone(&self.secrets),
            events: EventBus::default(),
            commands: crate::core::communication::CommandBus::default(),
            config_path: Some(self.config_file.clone()),
            database_host_slot: Arc::clone(&self.database_host_slot),
        }
    }

    /// Fetch or create the 32-byte SQLCipher master key (PSD 5.3).
    ///
    /// Generated once with a CSPRNG, stored only in the secret store, and
    /// passed to `PRAGMA key = "x'<hex>'"` by the storage feature at `P2-01`.
    ///
    /// P1-13: on a headless boot the Secret Service is unreachable and the
    /// in-memory fallback starts EMPTY every process — without the keyfile
    /// mirror this minted a fresh key each boot and the app lost access to
    /// its own database ("file is not a database"). Adopt the keyfile
    /// mirror first (the shared-services `ensure_master_key` already had
    /// this arm), and mirror every minted key back for the next boot.
    pub async fn ensure_master_key(&self) -> Result<SecretValue, ApplicationError> {
        // P1-13b: the keyfile mirror is the ground truth for the key the
        // database was minted with — a stale Secret Service key cannot open
        // it. When the two disagree, the valid keyfile wins.
        let keyfile = self.paths.data_dir.join("db_master_key.hex");
        if let Ok(raw) = std::fs::read_to_string(&keyfile) {
            let hex = raw.trim().to_string();
            let valid =
                hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit());
            if valid {
                if let Some(existing) = self.secrets.get(DB_MASTER_KEY).await? {
                    if existing.expose() != hex {
                        info!(
                            keyfile = %keyfile.display(),
                            "secret-store key differs from keyfile mirror; adopting keyfile"
                        );
                    }
                }
                self.secrets
                    .set(DB_MASTER_KEY, SecretValue::new(hex.clone()))
                    .await?;
                return Ok(SecretValue::new(hex));
            }
            warn!(
                keyfile = %keyfile.display(),
                len = raw.trim().len(),
                "keyfile mirror malformed; minting a fresh key"
            );
        }
        let key = generate_master_key()?;
        self.secrets.set(DB_MASTER_KEY, key.clone()).await?;
        // Mirror for the next boot: the in-memory fallback forgets at exit.
        let _ = std::fs::write(&keyfile, key.expose());
        info!(
            keyfile = %keyfile.display(),
            "minted fresh db master key; mirrored to keyfile"
        );
        Ok(key)
    }
}

/// Composition-root migration run (PSD 4.4, tasks.json `P2-01`).
///
/// Walks the whole module tree in topological order, collects the
/// migrations contributed by every runtime-enabled module, discovers the
/// SQLCipher DatabaseHost exposed by `storage.sqlite_store` through the
/// PSD 4.1 capability mechanism, and applies all pending migrations
/// (each inside a single transaction, recorded idempotently in
/// `schema_migrations`). Returns the number of newly applied migrations.
///
/// This lives in the composition root because the DatabaseHost belongs to
/// the storage feature while the migration DDL belongs to the features
/// that own their schemas — the tree walk is the only layer that sees both.
pub async fn run_database_migrations(
    registry: &ModuleRegistry,
    ctx: &ModuleContext,
) -> Result<usize, ModuleError> {
    let contributions: Vec<(&'static str, Vec<ModuleMigration>)> = {
        let config = ctx.config.read().await;
        registry
            .walk()
            .iter()
            .filter(|module| {
                config.is_enabled(
                    module.manifest().id,
                    module.manifest().runtime_enabled_by_default,
                )
            })
            .filter(|module| !module.migrations().is_empty())
            .map(|module| (module.manifest().id, module.migrations()))
            .collect()
    };

    let host = registry
        .walk()
        .iter()
        .find_map(|module| {
            let capability: Arc<dyn std::any::Any + Send + Sync> =
                module.domain_capability()?;
            capability.downcast::<DatabaseHostHandle>().ok()
        })
        .ok_or_else(|| {
            ModuleError::Init(
                "no DatabaseHost exposed by any module (storage.sqlite_store                  missing or disabled)"
                    .into(),
            )
        })?;

    // Publish the host into the shared slot so every persistence feature
    // can route writes through it without lifecycle-order coupling.
    let _ = ctx.database_host_slot.set(Arc::clone(&host.0));

    host.0
        .migrate_all(&contributions)
        .map_err(|err| ModuleError::Init(format!("database migrations failed: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::shared_services::paths::MockEnv;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("slackmem-app-bootstrap-{}-{n}", std::process::id()))
    }

    #[tokio::test]
    async fn bootstrap_creates_dirs_config_and_master_key() {
        let root = unique_root();
        let env = MockEnv::new(&[
            ("HOME", root.to_str().expect("utf8 root")),
            (
                "XDG_DATA_HOME",
                root.join("data").to_str().expect("utf8 data"),
            ),
        ]);
        let store = Arc::new(InMemorySecretStore::new());

        let manager = ApplicationManager::bootstrap_from(&env, Some(store.clone() as _))
            .await
            .expect("bootstrap succeeds");

        assert!(manager.paths.config_dir.is_dir());
        assert!(manager.paths.data_dir.is_dir());
        assert!(manager.paths.models_dir.is_dir());
        assert_eq!(manager.secrets_backend, SecretsBackend::InMemory);
        assert!(
            manager.config_path().exists(),
            "first run must write config.toml"
        );

        // Master key lifecycle: created once, then stable across calls.
        let first = manager
            .ensure_master_key()
            .await
            .expect("master key created");
        let second = manager
            .ensure_master_key()
            .await
            .expect("master key fetched");
        assert_eq!(first.expose(), second.expose());
        assert_eq!(first.expose().len(), 64);

        // The key really lives in the store, not just in memory of the manager.
        let stored = store.get(DB_MASTER_KEY).await.unwrap().expect("stored");
        assert_eq!(stored.expose(), first.expose());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn bootstrap_survives_without_any_xdg_overrides() {
        let root = unique_root();
        let env = MockEnv::new(&[("HOME", root.to_str().expect("utf8 root"))]);
        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("bootstrap with bare HOME");

        assert_eq!(
            manager.paths.config_dir,
            root.join(".config").join("slackmem")
        );
        assert_eq!(
            manager.paths.data_dir,
            root.join(".local").join("share").join("slackmem")
        );
        assert!(manager.config_path().exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn config_edits_persist_across_bootstrap() {
        let root = unique_root();
        let env = MockEnv::new(&[
            ("HOME", root.to_str().expect("utf8 root")),
            (
                "XDG_CONFIG_HOME",
                root.join("cfg").to_str().expect("utf8 cfg"),
            ),
        ]);

        {
            let manager = ApplicationManager::bootstrap_from(
                &env,
                Some(Arc::new(InMemorySecretStore::new())),
            )
            .await
            .expect("first bootstrap");
            {
                let mut config = manager.config.write().await;
                config.set_enabled("llm_providers", true);
                config.set_value(
                    "llm_providers",
                    "active_preset",
                    toml::Value::String("ollama".into()),
                );
                config.save(&manager.config_path()).expect("save");
            }
        }

        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("second bootstrap");
        assert!(
            manager
                .config
                .read()
                .await
                .is_enabled("llm_providers", false)
        );
        assert_eq!(
            manager
                .config
                .read()
                .await
                .get_string("llm_providers", "active_preset"),
            Some("ollama")
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
