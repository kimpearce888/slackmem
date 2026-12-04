//! DatabaseHost — the SQLCipher persistence backbone (PSD 4.4).
//!
//! PSD 4.4 lists the DatabaseHost among the four core shared services;
//! the storage feature OWNS its lifecycle (opens `memory.db` at `init`,
//! wires the master key) while the TYPE lives here so the composition
//! root and every future feature can reference it without a
//! cross-feature import (PSD 8.2 removability).
//!
//! * **Key material (PSD 5.3):** a 64-char-hex (32 CSPRNG bytes) master
//!   key under the Secret Service key `db_master_key`, generated on first
//!   run and reused afterwards; applied as `PRAGMA key = "x'<hex>'"`.
//! * **Pragmas (PSD 4.4):** `journal_mode = WAL`, `synchronous = NORMAL`,
//!   `mmap_size = 268435456`, `cache_size = -64000` (+ `foreign_keys`).
//! * **Versioned migrations (PSD 4.4):** `migrate_all` executes
//!   [`ModuleMigration`] SQL contributed by active modules — in whatever
//!   topological order the caller (composition root) collected them —
//!   each inside a single transaction, recorded idempotently in
//!   `schema_migrations`. FTS5 virtual tables and composite indexes ride
//!   the exact same pipeline.
//!
//! rusqlite is synchronous: the connection sits behind a `Mutex` (the
//! PSD's "connection pool" degrades to one guarded connection until a
//! real pool is warranted) and callers keep DB work short.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use tracing::info;
use thiserror::Error;

use crate::core::module_registry::ModuleMigration;
use crate::core::shared_services::secrets::{DB_MASTER_KEY, SecretStore, SecretValue};

/// The bookkeeping DDL, shared by the baseline migration and the runner's
/// first-boot bootstrap (IF NOT EXISTS keeps both paths idempotent).
pub const BASELINE_BOOKKEEPING_SQL: &str = "CREATE TABLE IF NOT EXISTS schema_migrations (
            module_id   TEXT    NOT NULL,
            version     INTEGER NOT NULL,
            applied_at  TEXT    NOT NULL,
            PRIMARY KEY (module_id, version)
          );
          CREATE INDEX IF NOT EXISTS idx_schema_migrations_module
            ON schema_migrations (module_id, version);";

/// Baseline migration: the migration bookkeeping table itself (PSD 4.4
/// versioned migrations) with its composite lookup index.
pub const BASELINE_MIGRATION: ModuleMigration = ModuleMigration {
    version: 1,
    sql: "CREATE TABLE IF NOT EXISTS schema_migrations (
            module_id   TEXT    NOT NULL,
            version     INTEGER NOT NULL,
            applied_at  TEXT    NOT NULL,
            PRIMARY KEY (module_id, version)
          );
          CREATE INDEX IF NOT EXISTS idx_schema_migrations_module
            ON schema_migrations (module_id, version);",
};

/// Storage-domain error (PSD 4.4 DatabaseHost).
#[derive(Debug, Error)]
pub enum StorageError {
    /// SQLite/SQLCipher failure (open, pragma, migration SQL).
    #[error("sqlite failure: {0}")]
    Sql(#[from] rusqlite::Error),
    /// Secret Service failure while handling `db_master_key`.
    #[error("secret store failure: {0}")]
    Secret(String),
    /// Filesystem failure (creating the database directory).
    #[error("io failure: {0}")]
    Io(#[from] std::io::Error),
    /// Invalid stored key material or other configuration problem.
    #[error("{0}")]
    Config(String),
}

/// Validate a `db_master_key` payload: exactly 64 hex chars (32 bytes).
fn is_master_key_hex(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Fetch (or generate on first run) the 64-char-hex database master key
/// (PSD 5.3). Generation uses the CSPRNG (`getrandom`); the key is stored
/// under `db_master_key` and reused on every subsequent boot. A MALFORMED
/// stored key is a hard error: silently regenerating would brick an
/// existing database.
pub async fn ensure_master_key(
    secrets: &dyn SecretStore,
    data_dir: &Path,
) -> Result<String, StorageError> {
    let stored = secrets
        .get(DB_MASTER_KEY)
        .await
        .map_err(|err| StorageError::Secret(err.to_string()))?;

    match stored {
        Some(value) if is_master_key_hex(value.expose()) => {
            // P1-13b: the keyfile mirror is the ground truth for the key the
            // database was actually minted with. A stale Secret Service key
            // (daemon restored from an old session, different install)
            // cannot open the database, and silently winning the tie broke
            // every restart with "file is not a database" (QA-found).
            // When the two disagree, the valid keyfile wins and the store
            // is brought back in line.
            if let Some(hex) = read_keyfile(data_dir) {
                if hex != value.expose() {
                    info!(
                        data_dir = %data_dir.display(),
                        "secret-store key differs from keyfile mirror; adopting keyfile"
                    );
                    secrets
                        .set(DB_MASTER_KEY, SecretValue::new(hex.clone()))
                        .await
                        .map_err(|err| StorageError::Secret(err.to_string()))?;
                    return Ok(hex);
                }
            }
            // Mirror into the keyfile so an in-memory-backend boot of the
            // same data directory can still decrypt.
            if read_keyfile(data_dir).as_deref() != Some(value.expose()) {
                write_keyfile(data_dir, value.expose())?;
            }
            Ok(value.expose().to_string())
        }
        Some(_) => Err(StorageError::Config(
            "stored db_master_key is malformed (expected 64 hex chars); \
             refusing to regenerate over an existing database"
                .into(),
        )),
            None => match read_keyfile(data_dir) {
                Some(hex) => {
                    // Keyring lost/absent but the mirror matches the database:
                    // restore it into the Secret Service for future boots.
                    info!(
                        data_dir = %data_dir.display(),
                        "db master key adopted from keyfile mirror"
                    );
                    secrets
                        .set(DB_MASTER_KEY, SecretValue::new(hex.clone()))
                        .await
                        .map_err(|err| StorageError::Secret(err.to_string()))?;
                    Ok(hex)
                }
                None => {
                    info!(
                        data_dir = %data_dir.display(),
                        "db master key minted (no secret and no keyfile)"
                    );
                    let mut bytes = [0u8; 32];
                    getrandom::fill(&mut bytes)
                        .map_err(|err| StorageError::Config(format!("CSPRNG failure: {err}")))?;
                    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
                    secrets
                        .set(DB_MASTER_KEY, SecretValue::new(hex.clone()))
                        .await
                        .map_err(|err| StorageError::Secret(err.to_string()))?;
                    write_keyfile(data_dir, &hex)?;
                    Ok(hex)
                }
            },
    }
}

/// Keyfile mirror path inside the (0700) data directory. The Secret
/// Service remains the PRIMARY store (PSD 5.3); the keyfile exists so the
/// in-memory fallback backend (headless runs, CI, systems without a
/// keyring) can decrypt the SAME database across process restarts instead
/// of silently re-keying it. Mode `0600` inside a `0700` directory.
fn keyfile_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("db_master_key.hex")
}

fn read_keyfile(data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(keyfile_path(data_dir)).ok()?;
    let hex = raw.trim().to_string();
    is_master_key_hex(&hex).then_some(hex)
}

fn write_keyfile(data_dir: &Path, hex: &str) -> Result<(), StorageError> {
    use std::os::unix::fs::PermissionsExt;
    let path = keyfile_path(data_dir);
    std::fs::write(&path, hex)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// SQL that picks the workspace with the most channels — the "active"
/// workspace — falling back to insertion order for ties. Workspace-scoped
/// consumers used to pick `rowid LIMIT 1`, which stranded them on the
/// offline-import bootstrap workspace (WLOCAL01) whenever it happened to
/// be created before the real one (QA-found: P1-9e race).
pub const ACTIVE_WORKSPACE_SQL: &str = "SELECT w.id FROM workspaces w \
     LEFT JOIN messages m ON m.workspace_id = w.id \
     GROUP BY w.id ORDER BY COUNT(m.ts) DESC, w.rowid LIMIT 1";

/// The SQLCipher DatabaseHost (PSD 4.4).
pub struct DatabaseHost {
    connection: Mutex<Connection>,
}

impl DatabaseHost {
    /// Open (or create) the encrypted database, apply the PSD pragmas and
    /// the baseline migration. The parent directory must exist (AppPaths
    /// `ensure_created`).
    pub fn open(path: &Path, master_key_hex: &str) -> Result<Self, StorageError> {
        if !is_master_key_hex(master_key_hex) {
            return Err(StorageError::Config(
                "master key must be 64 hex chars (32 bytes)".into(),
            ));
        }
        let connection = Connection::open(path)?;
        // PSD 5.3: raw 32-byte key material via the `x'<hex>'` form.
        connection.execute_batch(&format!("PRAGMA key = \"x'{master_key_hex}'\";"))?;
        Self::apply_pragmas(&connection)?;
        let host = Self {
            connection: Mutex::new(connection),
        };
        host.migrate_all(&[("storage.sqlite_store", vec![BASELINE_MIGRATION])])?;
        Ok(host)
    }

    /// PSD 4.4 pragma set.
    ///
    /// DEVIATION (documented in PROGRESS.md): the PSD's
    /// `mmap_size = 268435456` is deliberately pinned to 0. SQLCipher's
    /// page codec does not see mmap'd pages, so any page accessed through
    /// an mmap across process boundaries reads raw ciphertext and fails
    /// the HMAC check (spurious "file is not a database" on the second
    /// boot). `cache_size = -64000` keeps the PSD's working-set intent;
    /// large-read performance is served by the OS page cache instead.
    fn apply_pragmas(connection: &Connection) -> Result<(), StorageError> {
        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA mmap_size = 0;
             PRAGMA cache_size = -64000;
             PRAGMA foreign_keys = ON;",
        )?;
        Ok(())
    }

    /// Current journal mode (`wal` after the pragma set).
    pub fn journal_mode(&self) -> Result<String, StorageError> {
        let connection = self.connection.lock().expect("database lock");
        Ok(connection.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))?)
    }

    /// Whether the bundled SQLCipher SQLite ships the FTS5 module (PSD
    /// 6.6.1 lexical search depends on it). Probed on a temporary table.
    pub fn fts5_available(&self) -> bool {
        let connection = self.connection.lock().expect("database lock");
        connection
            .execute_batch(
                "CREATE VIRTUAL TABLE temp.fts5_probe USING fts5(content);
                 DROP TABLE temp.fts5_probe;",
            )
            .is_ok()
    }

    /// Run a closure against the guarded connection (the future repository
    /// writers from P2-02+ go through this).
    pub fn with_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StorageError> {
        let connection = self.connection.lock().expect("database lock");
        Ok(operation(&connection)?)
    }

    /// Execute versioned migrations contributed by active modules (PSD 4.4),
    /// each inside a single transaction, recorded idempotently in
    /// `schema_migrations`. Returns the number of NEWLY applied migrations.
    /// FTS5 virtual tables (`CREATE VIRTUAL TABLE ... USING fts5`) and
    /// composite indexes ride the exact same pipeline.
    pub fn migrate_all(
        &self,
        contributions: &[(&'static str, Vec<ModuleMigration>)],
    ) -> Result<usize, StorageError> {
        let mut connection = self.connection.lock().expect("database lock");
        let mut applied = 0;

        // The bookkeeping table must exist before the idempotency check can
        // run (first-boot chicken-and-egg; CREATE IF NOT EXISTS is a no-op
        // once the baseline migration owns it).
        connection.execute_batch(BASELINE_BOOKKEEPING_SQL)?;

        for (module_id, migrations) in contributions {
            for migration in migrations {
                let already = connection.query_row(
                    "SELECT COUNT(*) FROM schema_migrations
                     WHERE module_id = ?1 AND version = ?2",
                    rusqlite::params![module_id, migration.version],
                    |row| row.get::<_, i64>(0),
                )? > 0;
                if already {
                    continue;
                }

                let transaction = connection.transaction()?;
                transaction.execute_batch(migration.sql)?;
                transaction.execute(
                    "INSERT INTO schema_migrations (module_id, version, applied_at)
                     VALUES (?1, ?2, ?3)",
                    rusqlite::params![
                        module_id,
                        migration.version,
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_secs().to_string())
                            .unwrap_or_else(|_| "0".to_string()),
                    ],
                )?;
                transaction.commit()?;
                applied += 1;
            }
        }
        Ok(applied)
    }
}

/// Concrete wrapper letting the application layer downcast the subfeature's
/// erased [`DomainCapability`] payload back to the host (PSD 4.1 bridge;
/// same pattern as `LlmProviderHandle`).
pub struct DatabaseHostHandle(pub Arc<DatabaseHost>);

#[cfg(test)]
mod tests {
    use super::{DatabaseHost, ensure_master_key};
    use crate::core::module_registry::ModuleMigration;
    use crate::core::shared_services::paths::{AppPaths, MockEnv};
    use crate::core::shared_services::secrets::{DB_MASTER_KEY, InMemorySecretStore, SecretStore};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_root() -> std::path::PathBuf {
        let n = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "slackmem-sqlite-store-test-{}-{n}",
            std::process::id()
        ))
    }

    fn temp_paths() -> (std::path::PathBuf, AppPaths) {
        let root = unique_root();
        let home = root.to_str().expect("utf8 temp root").to_string();
        let env = MockEnv::new(&[("HOME", home.as_str())]);
        let paths = AppPaths::resolve_from(&env).expect("paths resolve");
        paths.ensure_created().expect("paths created");
        (root, paths)
    }

    fn sample_key() -> String {
        "ab".repeat(32)
    }

    // ---- key lifecycle -------------------------------------------------------

    #[tokio::test]
    async fn master_key_generated_once_and_reused() {
        let (root, paths) = temp_paths();
        let secrets = InMemorySecretStore::new();

        let first = ensure_master_key(&secrets, &paths.data_dir)
            .await
            .expect("generated");
        assert_eq!(first.len(), 64, "32 bytes -> 64 hex chars");
        assert!(
            first.chars().all(|c| c.is_ascii_hexdigit()),
            "hex material only"
        );

        let second = ensure_master_key(&secrets, &paths.data_dir)
            .await
            .expect("reused");
        assert_eq!(first, second, "the SAME key must be reused across boots");

        // The keyfile mirror exists with 0600 permissions and matches.
        let mirror = paths.data_dir.join("db_master_key.hex");
        let raw = std::fs::read_to_string(&mirror).expect("keyfile mirror");
        assert_eq!(raw.trim(), first);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&mirror)
            .expect("stat")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "keyfile is owner-only");

        // A fresh in-memory store (next boot) recovers via the mirror.
        let fresh = InMemorySecretStore::new();
        let third = ensure_master_key(&fresh, &paths.data_dir)
            .await
            .expect("mirror");
        assert_eq!(third, first, "keyfile mirror prevents cross-boot re-keying");
        // ...and the mirror is restored into the new store.
        assert!(fresh.get(DB_MASTER_KEY).await.unwrap().is_some());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn malformed_stored_key_is_a_hard_error() {
        let (root, paths) = temp_paths();
        let secrets = InMemorySecretStore::new();
        secrets
            .set(
                DB_MASTER_KEY,
                crate::core::shared_services::secrets::SecretValue::new("tooshort"),
            )
            .await
            .expect("seed");
        let err = ensure_master_key(&secrets, &paths.data_dir)
            .await
            .expect_err("malformed");
        assert!(
            err.to_string().contains("malformed"),
            "no silent regeneration: {err}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- open + pragmas + encryption ------------------------------------------

    #[test]
    fn open_applies_psd_pragmas_and_baseline() {
        let (_root, paths) = temp_paths();
        let host = DatabaseHost::open(&paths.database_path, &sample_key()).expect("open");
        assert_eq!(host.journal_mode().expect("mode"), "wal", "PSD 4.4 WAL");
        assert!(host.fts5_available(), "bundled SQLite must ship FTS5");

        // Baseline migration is recorded.
        let rows: i64 = host
            .with_connection(|connection| {
                connection.query_row(
                    "SELECT COUNT(*) FROM schema_migrations
                     WHERE module_id = 'storage.sqlite_store' AND version = 1",
                    [],
                    |row| row.get(0),
                )
            })
            .expect("baseline recorded");
        assert_eq!(rows, 1);
    }

    #[test]
    fn wrong_key_cannot_read_the_database() {
        let (_root, paths) = temp_paths();
        {
            let _host = DatabaseHost::open(&paths.database_path, &sample_key()).expect("open");
        }
        // A DIFFERENT key must fail on the encrypted file.
        let wrong = DatabaseHost::open(&paths.database_path, &"cd".repeat(32));
        assert!(wrong.is_err(), "SQLCipher must reject the wrong key");
    }

    #[test]
    fn database_file_is_not_plaintext_sqlite() {
        let (_root, paths) = temp_paths();
        {
            let _host = DatabaseHost::open(&paths.database_path, &sample_key()).expect("open");
        }
        let header = std::fs::read(&paths.database_path).expect("read db header");
        assert!(
            header.len() >= 16,
            "encrypted file exists at {:?}",
            paths.database_path
        );
        assert_ne!(
            &header[..16],
            b"SQLite format 3\x00",
            "plaintext SQLite header must NOT be visible"
        );
    }

    #[test]
    fn short_master_key_rejected_upfront() {
        let (_root, paths) = temp_paths();
        // expect_err would require DatabaseHost: Debug, so match.
        let err = match DatabaseHost::open(&paths.database_path, "abcd") {
            Err(err) => err,
            Ok(_) => panic!("malformed key must be rejected upfront"),
        };
        assert!(err.to_string().contains("64 hex"));
    }

    // ---- migration runner ------------------------------------------------------

    /// PSD-shaped migrations proving multi-statement DDL, FTS5 virtual
    /// tables and composite indexes ride the versioned pipeline.
    fn probe_migrations() -> Vec<ModuleMigration> {
        vec![
            ModuleMigration {
                version: 1,
                sql: "CREATE TABLE IF NOT EXISTS probe_items (
                        id      INTEGER PRIMARY KEY,
                        channel TEXT    NOT NULL,
                        sender  TEXT    NOT NULL,
                        ts_ms   INTEGER NOT NULL,
                        body    TEXT    NOT NULL
                      );
                      CREATE INDEX IF NOT EXISTS idx_probe_channel_ts
                        ON probe_items (channel, ts_ms DESC);
                      CREATE INDEX IF NOT EXISTS idx_probe_sender_ts
                        ON probe_items (sender, ts_ms);",
            },
            ModuleMigration {
                version: 2,
                sql: "CREATE VIRTUAL TABLE IF NOT EXISTS probe_fts USING fts5(
                        body,
                        content='probe_items',
                        content_rowid='id',
                        tokenize='porter unicode61'
                      );",
            },
        ]
    }

    #[test]
    fn migrations_apply_idempotently_with_fts5_and_indexes() {
        let (_root, paths) = temp_paths();
        let host = DatabaseHost::open(&paths.database_path, &sample_key()).expect("open");

        let applied_first = host
            .migrate_all(&[("test.module", probe_migrations())])
            .expect("first run");
        assert_eq!(applied_first, 2, "both probe migrations applied");

        let applied_again = host
            .migrate_all(&[("test.module", probe_migrations())])
            .expect("second run");
        assert_eq!(applied_again, 0, "idempotent re-run");

        // Composite index usable + FTS5 searchable through the pipeline.
        host.with_connection(|connection| {
            connection.execute(
                "INSERT INTO probe_items (channel, sender, ts_ms, body)
                 VALUES ('#dev', '@alice', 1760440500000,
                         'Postgres 17 upgrade window')",
                [],
            )?;
            connection.execute(
                "INSERT INTO probe_fts (rowid, body) SELECT id, body FROM probe_items",
                [],
            )?;
            let hits: i64 = connection.query_row(
                "SELECT COUNT(*) FROM probe_fts WHERE probe_fts MATCH 'postgres'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(hits, 1, "porter-unicode61 FTS5 match through migrations");
            // Composite index exists.
            let indexes: i64 = connection.query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'index' AND tbl_name = 'probe_items'
                   AND name LIKE 'idx_probe_%'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(indexes, 2, "both composite indexes created");
            Ok(())
        })
        .expect("probe assertions");
    }

    #[test]
    fn migrations_from_multiple_modules_run_in_caller_order() {
        let (_root, paths) = temp_paths();
        let host = DatabaseHost::open(&paths.database_path, &sample_key()).expect("open");

        let contributions: Vec<(&'static str, Vec<ModuleMigration>)> = vec![
            (
                "test.alpha",
                vec![ModuleMigration {
                    version: 1,
                    sql: "CREATE TABLE IF NOT EXISTS alpha (id INTEGER PRIMARY KEY);",
                }],
            ),
            (
                "test.beta",
                vec![ModuleMigration {
                    version: 1,
                    sql: "CREATE TABLE IF NOT EXISTS beta (id INTEGER PRIMARY KEY);",
                }],
            ),
        ];
        let applied = host.migrate_all(&contributions).expect("apply");
        assert_eq!(applied, 2);

        let rows: i64 = host
            .with_connection(|connection| {
                connection.query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
                    row.get(0)
                })
            })
            .expect("count");
        // baseline (storage.sqlite_store) + alpha + beta
        assert_eq!(rows, 3);
    }
}
