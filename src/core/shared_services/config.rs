//! Modular configuration schema for `~/.config/slackmem/config.toml` (PSD 5.2).
//!
//! Every module reads and writes strictly within its own
//! `[modules."<module_id>"]` table, so removing a module can never break the
//! deserialization of unrelated modules: unknown module tables and unknown
//! keys are preserved verbatim on round-trip.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Configuration for a single module (`[modules."<id>"]`).
///
/// `enabled` is the standard runtime toggle; every other key is module-owned
/// payload preserved verbatim in `values` (PSD 5.2 sample keys such as
/// `active_preset`, `base_url`, `speed`, `settled_thread_delay_secs`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModuleConfig {
    /// Runtime enable/disable toggle shared by every module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Module-specific keys, owned exclusively by this module ID.
    #[serde(flatten, default, skip_serializing_if = "toml::Table::is_empty")]
    pub values: toml::Table,
}

impl ModuleConfig {
    /// Toggle `enabled` while keeping all module-owned keys untouched.
    #[allow(dead_code)] // consumed by P1-02 module_registry runtime toggles
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = Some(enabled);
    }
}

/// Root configuration document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlackMemConfig {
    /// Per-module configuration keyed by dot-delimited module ID
    /// (e.g. `llm_providers`, `llm_providers.lm_studio`). `BTreeMap` keeps
    /// serialized output deterministic.
    #[serde(default)]
    pub modules: BTreeMap<String, ModuleConfig>,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse config.toml: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("failed to serialize config.toml: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("failed to write config file {path}: {source}")]
    Write {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

impl SlackMemConfig {
    /// Parse from an in-memory TOML document.
    pub fn load_from_str(doc: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(doc)?)
    }

    /// Load from `$XDG_CONFIG_HOME/slackmem/config.toml`.
    ///
    /// A missing file is not an error: a fresh installation starts with the
    /// default (empty) configuration, which callers persist via [`Self::save`].
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(doc) => Self::load_from_str(&doc),
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Read {
                path: path.display().to_string(),
                source,
            }),
        }
    }

    /// Atomically persist: write a sibling temp file, `fsync`, then rename
    /// over the destination (crash-safe against partial writes).
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let doc = self.to_toml_string()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: path.display().to_string(),
                source,
            })?;
        }
        let tmp = path.with_extension(format!("toml.tmp.{}", std::process::id()));
        {
            use std::io::Write as _;
            let mut file = fs::File::create(&tmp).map_err(|source| ConfigError::Write {
                path: tmp.display().to_string(),
                source,
            })?;
            file.write_all(doc.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|source| ConfigError::Write {
                    path: tmp.display().to_string(),
                    source,
                })?;
        }
        fs::rename(&tmp, path).map_err(|source| ConfigError::Write {
            path: path.display().to_string(),
            source,
        })?;
        Ok(())
    }

    /// Serialize to the canonical TOML form.
    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Borrow a module's config if present.
    #[allow(dead_code)] // PSD 5.2 contract: consumed by feature managers from P1-04 onward
    pub fn module(&self, id: &str) -> Option<&ModuleConfig> {
        self.modules.get(id)
    }

    /// Runtime enable flag for a module with an explicit default for absent
    /// entries (build-time defaults come from `feature.toml` at P1-02).
    #[allow(dead_code)] // consumed by P1-02 module_registry runtime toggles
    pub fn is_enabled(&self, id: &str, default: bool) -> bool {
        self.modules
            .get(id)
            .and_then(|m| m.enabled)
            .unwrap_or(default)
    }

    /// Set the runtime enable flag, creating the module table if needed.
    #[allow(dead_code)] // consumed by P1-02 module_registry runtime toggles
    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        self.modules
            .entry(id.to_string())
            .or_default()
            .set_enabled(enabled);
    }

    /// Read a boolean key inside a module table.
    #[allow(dead_code)] // consumed by feature settings readers from P1-04 onward
    pub fn get_bool(&self, id: &str, key: &str) -> Option<bool> {
        self.module(id)?.values.get(key)?.as_bool()
    }

    /// Read a string key inside a module table.
    #[allow(dead_code)] // consumed by feature settings readers from P1-04 onward
    pub fn get_string(&self, id: &str, key: &str) -> Option<&str> {
        self.module(id)?.values.get(key)?.as_str()
    }

    /// Read an integer key inside a module table.
    #[allow(dead_code)] // consumed by feature settings readers from P1-04 onward
    pub fn get_i64(&self, id: &str, key: &str) -> Option<i64> {
        self.module(id)?.values.get(key)?.as_integer()
    }

    /// Write an arbitrary module-owned key, creating the table if needed.
    #[allow(dead_code)] // consumed by feature settings writers from P1-04 onward
    pub fn set_value(&mut self, id: &str, key: &str, value: toml::Value) {
        self.modules
            .entry(id.to_string())
            .or_default()
            .values
            .insert(key.to_string(), value);
    }
}

impl fmt::Display for SlackMemConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "config with {} module tables", self.modules.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verbatim PSD 5.2 sample document.
    const PSD_SAMPLE: &str = r#"
[modules."llm_providers"]
enabled = true
active_preset = "lm_studio"
active_model = "qwen3-14b-instruct"
answer_style = "balanced"
memory_window = "medium_16k"
request_timeout_secs = 120
force_json_fallback = false

[modules."llm_providers.lm_studio"]
enabled = true
base_url = "http://127.0.0.1:1234"

[modules."collection.history_backfill"]
enabled = true
speed = "gentle"

[modules."intelligence"]
enabled = true
only_when_idle = true
idle_threshold_secs = 300
pause_on_battery = true
settled_thread_delay_secs = 7200
skip_casual_chatter = true

[modules."intelligence.decisions"]
enabled = true

[modules."intelligence.action_items"]
enabled = true

[modules."intelligence.risks"]
enabled = true

[modules."intelligence.open_questions"]
enabled = true

[modules."workspace_ux.storage_privacy"]
enabled = true
background_sync_enabled = true
"#;

    #[test]
    fn parses_psd_sample() {
        let cfg = SlackMemConfig::load_from_str(PSD_SAMPLE).expect("psd sample parses");
        assert_eq!(cfg.modules.len(), 9);
        assert_eq!(
            cfg.get_string("llm_providers", "active_preset"),
            Some("lm_studio")
        );
        assert_eq!(
            cfg.get_string("llm_providers.lm_studio", "base_url"),
            Some("http://127.0.0.1:1234")
        );
        assert_eq!(
            cfg.get_i64("intelligence", "settled_thread_delay_secs"),
            Some(7200)
        );
        assert_eq!(cfg.get_bool("intelligence", "pause_on_battery"), Some(true));
        assert_eq!(
            cfg.get_string("collection.history_backfill", "speed"),
            Some("gentle")
        );
        assert!(cfg.is_enabled("workspace_ux.storage_privacy", false));
    }

    #[test]
    fn roundtrip_preserves_unknown_modules_and_keys() {
        let cfg = SlackMemConfig::load_from_str(PSD_SAMPLE).expect("psd sample parses");
        let serialized = cfg.to_toml_string().expect("serialize");
        let reparsed = SlackMemConfig::load_from_str(&serialized).expect("reparse serialized form");
        assert_eq!(cfg, reparsed);

        // A module nobody knows about must survive untouched (PSD 5.2 law).
        let with_unknown =
            format!("{serialized}\n[modules.\"future.widget\"]\nenabled = true\nmystery = 42\n");
        let reparsed2 = SlackMemConfig::load_from_str(&with_unknown).expect("reparse with unknown");
        assert_eq!(reparsed2.get_i64("future.widget", "mystery"), Some(42));
        assert!(reparsed2.is_enabled("future.widget", false));
    }

    #[test]
    fn enabled_defaults_and_toggling() {
        let cfg = SlackMemConfig::load_from_str(PSD_SAMPLE).expect("psd sample parses");
        assert!(cfg.is_enabled("llm_providers", true));
        // Missing module falls back to the caller-supplied default.
        assert!(!cfg.is_enabled("search.reranker", false));
        assert!(cfg.module("search.reranker").is_none());

        let mut cfg = cfg;
        cfg.set_enabled("search.reranker", true);
        assert!(cfg.is_enabled("search.reranker", false));
    }

    #[test]
    fn set_value_updates_only_target_module() {
        let mut cfg = SlackMemConfig::load_from_str(PSD_SAMPLE).expect("psd sample parses");
        cfg.set_value(
            "collection.history_backfill",
            "speed",
            toml::Value::String("normal".into()),
        );
        assert_eq!(
            cfg.get_string("collection.history_backfill", "speed"),
            Some("normal")
        );
        // Untouched sibling tables keep their values.
        assert_eq!(
            cfg.get_string("llm_providers", "active_preset"),
            Some("lm_studio")
        );
    }

    #[test]
    fn missing_file_yields_default_and_save_roundtrips() {
        let dir = std::env::temp_dir().join(format!("slackmem-cfg-test-{}", std::process::id()));
        let path = dir.join("nested").join("config.toml");
        let _ = fs::remove_dir_all(&dir);

        let cfg = SlackMemConfig::load(&path).expect("missing file -> default");
        assert_eq!(cfg.modules.len(), 0);

        let mut cfg = cfg;
        cfg.set_enabled("llm_providers", true);
        cfg.set_value(
            "intelligence",
            "idle_threshold_secs",
            toml::Value::Integer(300),
        );
        cfg.save(&path).expect("atomic save");

        let reloaded = SlackMemConfig::load(&path).expect("reload saved config");
        assert!(reloaded.is_enabled("llm_providers", false));
        assert_eq!(
            reloaded.get_i64("intelligence", "idle_threshold_secs"),
            Some(300)
        );
        assert!(
            !path
                .with_extension(format!("toml.tmp.{}", std::process::id()))
                .exists()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_error_is_reported() {
        assert!(matches!(
            SlackMemConfig::load_from_str("this is not [valid toml"),
            Err(ConfigError::Parse(_))
        ));
    }
}
