//! Compile-time manifest schema mirrored from `feature.toml` (PSD 3.1).
//!
//! The generated registry emits one `const`-constructible [`ModuleManifest`]
//! per discovered module so runtime code can query identity, lifecycle
//! defaults, dependency boundaries and capability tokens without touching the
//! filesystem.

/// Hierarchical kind of a discovered module (PSD 3.1 `kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKind {
    /// Top-level main feature (`src/features/<id>/`).
    Feature,
    /// Nested subfeature (`.../subfeatures/<id>/`).
    Subfeature,
}

impl ModuleKind {
    /// Parse the `feature.toml` string form (build.rs feeds the generated
    /// statics; this parser is used there and in tests).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "feature" => Some(Self::Feature),
            "subfeature" => Some(Self::Subfeature),
            _ => None,
        }
    }
}

/// Static metadata for a single module (mirrors `feature.toml`, PSD 3.1).
///
/// All string fields are `&'static` so the generated registry can embed the
/// whole manifest as a `const` item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleManifest {
    /// Dot-delimited hierarchical ID (e.g. `llm_providers.unsloth_studio`).
    pub id: &'static str,
    /// Human-readable display name.
    pub name: &'static str,
    /// Module semver.
    pub version: &'static str,
    /// Feature vs. subfeature.
    pub kind: ModuleKind,
    /// Parent module ID (`None` for top-level features).
    pub parent: Option<&'static str>,
    /// Struct in `module.rs` implementing [`crate::core::module_registry::FeatureModule`].
    pub entry_struct: &'static str,
    /// `lifecycle.build_enabled` — `false` excludes the module from the
    /// compiled binary entirely (honored by `build.rs` codegen).
    pub build_enabled: bool,
    /// `lifecycle.runtime_enabled_by_default` — default toggle state in
    /// `config.toml` (PSD 5.2).
    pub runtime_enabled_by_default: bool,
    /// `lifecycle.removable` — declares safe folder removal without breaking
    /// the parent (verified by `scripts/verify_removal.sh`).
    pub removable: bool,
    /// Hard requirements; `build.rs` aborts compilation if missing/disabled.
    pub mandatory_deps: &'static [&'static str],
    /// Soft requirements; degrade gracefully when absent.
    pub optional_deps: &'static [&'static str],
    /// Capability tokens exposed to parent managers (PSD 3.1).
    pub provides: &'static [&'static str],
    /// UI extension points contributed by this module (PSD 4.3).
    pub ui_slots: &'static [&'static str],
}

/// A versioned SQLite migration owned exclusively by one module
/// (PSD 4.1 `migrations()`; executed in topological order by `DatabaseHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleMigration {
    /// Monotonic version within the owning module.
    pub version: u32,
    /// SQL executed inside a single transaction by `DatabaseHost`.
    pub sql: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kind_strings() {
        assert_eq!(ModuleKind::parse("feature"), Some(ModuleKind::Feature));
        assert_eq!(
            ModuleKind::parse("subfeature"),
            Some(ModuleKind::Subfeature)
        );
        assert_eq!(ModuleKind::parse("plugin"), None);
    }

    #[test]
    fn manifest_default_migrations_are_empty() {
        use crate::core::module_registry::FeatureModule;
        use crate::core::module_registry::mock::MockModule;
        let module = MockModule::with_manifest(
            "m.mig",
            ModuleManifest {
                id: "m.mig",
                name: "m.mig",
                version: "0.0.0",
                kind: ModuleKind::Subfeature,
                parent: None,
                entry_struct: "MockModule",
                build_enabled: true,
                runtime_enabled_by_default: true,
                removable: true,
                mandatory_deps: &[],
                optional_deps: &[],
                provides: &[],
                ui_slots: &[],
            },
        );
        // A plain module owns no migrations unless it declares them.
        assert!(module.migrations().is_empty());
    }
}
