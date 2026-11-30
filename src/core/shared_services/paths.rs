//! XDG base-directory resolution for SlackMem (PSD 4.4, PSD 5.2, PRD 6).
//!
//! All persistent state lives under the XDG base directories with the
//! `slackmem` app name appended:
//!
//! | Directory     | Environment          | Default                   |
//! | :------------ | :------------------- | :------------------------ |
//! | `config_dir`  | `$XDG_CONFIG_HOME`   | `~/.config/slackmem`      |
//! | `data_dir`    | `$XDG_DATA_HOME`     | `~/.local/share/slackmem` |
//! | `cache_dir`   | `$XDG_CACHE_HOME`    | `~/.cache/slackmem`       |
//!
//! Derived artifacts (PRD 6): `data_dir/memory.db` (SQLCipher database),
//! `data_dir/vectors.usearch` (HNSW index) and `data_dir/models` (local
//! `fastembed` weights).

#[cfg(test)]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{env, fs};

use thiserror::Error;

/// Environment lookup abstraction so resolution stays deterministic and
/// testable without mutating process-global state (unsafe under edition 2024).
pub trait EnvLookup {
    fn lookup(&self, key: &str) -> Option<String>;
}

/// Reads the real process environment.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessEnv;

impl EnvLookup for ProcessEnv {
    fn lookup(&self, key: &str) -> Option<String> {
        env::var(key).ok().filter(|value| !value.is_empty())
    }
}

/// In-memory environment map used by unit tests (never compiled into the
/// shipped binary).
#[cfg(test)]
#[derive(Debug, Default, Clone)]
pub struct MockEnv {
    vars: HashMap<String, String>,
}

#[cfg(test)]
impl MockEnv {
    pub fn new(vars: &[(&str, &str)]) -> Self {
        Self {
            vars: vars
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }
}

#[cfg(test)]
impl EnvLookup for MockEnv {
    fn lookup(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }
}

#[derive(Debug, Error)]
pub enum PathsError {
    #[error("cannot resolve home directory: $HOME is not set")]
    NoHome,
}

/// Resolved SlackMem XDG directories and canonical artifact paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// `$XDG_CONFIG_HOME/slackmem` — holds `config.toml` (PSD 5.2).
    pub config_dir: PathBuf,
    /// `$XDG_DATA_HOME/slackmem` — holds the encrypted database, vector index
    /// and model weights (PRD 6). Created with mode `0700` (PRD 7.2).
    pub data_dir: PathBuf,
    /// `$XDG_CACHE_HOME/slackmem` — transient caches. Consumed by the
    /// collection features from P2-03 onward.
    #[allow(dead_code)] // PSD 4.4 contract: consumer arrives with P2-03 cache importer
    pub cache_dir: PathBuf,
    /// `data_dir/models` — cached fastembed search model weights (PRD 6).
    /// Consumed by `search.semantic_vector` at P3-03.
    #[allow(dead_code)] // PSD 4.4 contract: consumer arrives with P3-03 vector embedder
    pub models_dir: PathBuf,
    /// `data_dir/memory.db` — AES-256 SQLCipher database (PRD 6). Consumed by
    /// the storage feature at P2-01.
    #[allow(dead_code)] // PSD 4.4 contract: consumer arrives with P2-01 DatabaseHost
    pub database_path: PathBuf,
    /// `data_dir/vectors.usearch` — memory-mapped HNSW index (PRD 6).
    /// Consumed by `search.semantic_vector` at P3-03.
    #[allow(dead_code)] // PSD 4.4 contract: consumer arrives with P3-03 USearch host
    pub vector_index_path: PathBuf,
}

impl AppPaths {
    /// Resolve from an injected environment source (pure, testable).
    pub fn resolve_from(env: &dyn EnvLookup) -> Result<Self, PathsError> {
        let home = env
            .lookup("HOME")
            .map(PathBuf::from)
            .ok_or(PathsError::NoHome)?;

        let config_dir = xdg_dir(env, "XDG_CONFIG_HOME", &home, ".config");
        let data_dir = xdg_dir(env, "XDG_DATA_HOME", &home, ".local/share");
        let cache_dir = xdg_dir(env, "XDG_CACHE_HOME", &home, ".cache");

        Ok(Self {
            config_dir: config_dir.join("slackmem"),
            data_dir: data_dir.join("slackmem"),
            cache_dir: cache_dir.join("slackmem"),
            models_dir: data_dir.join("slackmem").join("models"),
            database_path: data_dir.join("slackmem").join("memory.db"),
            vector_index_path: data_dir.join("slackmem").join("vectors.usearch"),
        })
    }

    /// Create every directory; `data_dir` and `models_dir` are private
    /// (`0700`) because they hold encrypted user data (PRD 7.2).
    pub fn ensure_created(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(&self.cache_dir)?;
        fs::create_dir_all(&self.models_dir)?;
        if let Some(parent) = self.database_path.parent() {
            fs::create_dir_all(parent)?;
            set_private_dir(parent);
        }
        Ok(())
    }

    /// `$config_dir/config.toml` (PSD 5.2).
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}

fn xdg_dir(env: &dyn EnvLookup, var: &str, home: &Path, fallback: &str) -> PathBuf {
    match env.lookup(var) {
        Some(value) if Path::new(&value).is_absolute() => PathBuf::from(value),
        _ => home.join(fallback),
    }
}

#[cfg(unix)]
fn set_private_dir(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_private_dir(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_xdg_overrides() {
        let env = MockEnv::new(&[
            ("HOME", "/home/tester"),
            ("XDG_CONFIG_HOME", "/tmp/sm-cfg"),
            ("XDG_DATA_HOME", "/tmp/sm-data"),
            ("XDG_CACHE_HOME", "/tmp/sm-cache"),
        ]);
        let p = AppPaths::resolve_from(&env).expect("paths resolve");
        assert_eq!(p.config_dir, Path::new("/tmp/sm-cfg/slackmem"));
        assert_eq!(p.data_dir, Path::new("/tmp/sm-data/slackmem"));
        assert_eq!(p.cache_dir, Path::new("/tmp/sm-cache/slackmem"));
        assert_eq!(
            p.config_file(),
            Path::new("/tmp/sm-cfg/slackmem/config.toml")
        );
        assert_eq!(
            p.database_path,
            Path::new("/tmp/sm-data/slackmem/memory.db")
        );
        assert_eq!(
            p.vector_index_path,
            Path::new("/tmp/sm-data/slackmem/vectors.usearch")
        );
        assert_eq!(p.models_dir, Path::new("/tmp/sm-data/slackmem/models"));
    }

    #[test]
    fn falls_back_to_home_defaults() {
        let env = MockEnv::new(&[("HOME", "/home/tester")]);
        let p = AppPaths::resolve_from(&env).expect("paths resolve");
        assert_eq!(p.config_dir, Path::new("/home/tester/.config/slackmem"));
        assert_eq!(p.data_dir, Path::new("/home/tester/.local/share/slackmem"));
        assert_eq!(p.cache_dir, Path::new("/home/tester/.cache/slackmem"));
    }

    #[test]
    fn ignores_relative_xdg_values() {
        let env = MockEnv::new(&[
            ("HOME", "/home/tester"),
            ("XDG_CONFIG_HOME", "relative/path"),
        ]);
        let p = AppPaths::resolve_from(&env).expect("paths resolve");
        assert_eq!(p.config_dir, Path::new("/home/tester/.config/slackmem"));
    }

    #[test]
    fn errors_without_home() {
        let env = MockEnv::new(&[]);
        assert!(matches!(
            AppPaths::resolve_from(&env),
            Err(PathsError::NoHome)
        ));
    }
}
