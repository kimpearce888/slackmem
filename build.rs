//! SlackMem build script — recursive `feature.toml` scanner & registry codegen
//! (PSD 3.2, tasks.json `P1-02`).
//!
//! Deterministic pipeline executed on every build:
//! 1. Walk `src/features/` to arbitrary depth for dirs owning `feature.toml`.
//! 2. Emit `cargo:rerun-if-changed` directives for every touched folder.
//! 3. Validate identity/dependency boundaries (PSD 7 removal matrix: a
//!    missing mandatory dependency aborts compilation with an explicit
//!    message; `SLACKMEM_DISABLE_MODULES=id1,id2` can disable modules).
//! 4. Emit `$OUT_DIR/generated_registry.rs`: nested `#[path]` modules, one
//!    `const`-style `MANIFEST_*` static per module, and
//!    `build_module_tree()` wiring children into parents topologically.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use walkdir::WalkDir;

#[derive(Deserialize, Debug)]
struct ManifestFile {
    module: ModuleSection,
    #[serde(default)]
    lifecycle: LifecycleSection,
    #[serde(default)]
    dependencies: DependenciesSection,
    #[serde(default)]
    capabilities: CapabilitiesSection,
}

#[derive(Deserialize, Debug)]
struct ModuleSection {
    id: String,
    name: String,
    version: String,
    kind: String,
    #[serde(default)]
    parent: Option<String>,
    entry_struct: String,
}

#[derive(Deserialize, Debug, Default)]
struct LifecycleSection {
    #[serde(default = "default_true")]
    build_enabled: bool,
    #[serde(default = "default_true")]
    runtime_enabled_by_default: bool,
    #[serde(default = "default_true")]
    removable: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Debug, Default)]
struct DependenciesSection {
    #[serde(default)]
    mandatory: Vec<String>,
    #[serde(default)]
    optional: Vec<String>,
}

#[derive(Deserialize, Debug, Default)]
struct CapabilitiesSection {
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    ui_slots: Vec<String>,
}

#[derive(Debug)]
struct DiscoveredModule {
    manifest: ManifestFile,
    /// Directory relative to `src/`, e.g. `features/collection/subfeatures/ollama`.
    dir: String,
}

impl DiscoveredModule {
    fn id(&self) -> &str {
        &self.manifest.module.id
    }

    fn parent(&self) -> Option<&str> {
        self.manifest.module.parent.as_deref()
    }

    fn build_enabled(&self) -> bool {
        self.manifest.lifecycle.build_enabled
    }

    /// Rust module path inside the generated `features` tree, e.g.
    /// `features::collection::subfeatures::ollama`.
    fn mod_path(&self) -> String {
        let mut parts = vec!["features".to_string()];
        parts.extend(
            Path::new(&self.dir)
                .strip_prefix("features")
                .unwrap_or(Path::new(&self.dir))
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string()),
        );
        parts.join("::")
    }
}

fn sanitize_ident(raw: &str) -> String {
    let mut ident: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if ident.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        ident.insert(0, '_');
    }
    ident
}

fn manifest_static_ident(id: &str) -> String {
    format!("MANIFEST_{}", sanitize_ident(id).to_ascii_uppercase())
}

fn discover() -> Vec<DiscoveredModule> {
    let src_features = Path::new("src/features");
    if !src_features.is_dir() {
        return Vec::new();
    }

    let mut modules = Vec::new();
    for entry in WalkDir::new(src_features)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.file_name() == "feature.toml")
    {
        let dir = entry
            .path()
            .parent()
            .expect("feature.toml has a parent dir");
        let module_rs = dir.join("module.rs");
        if !module_rs.is_file() {
            panic!(
                "module '{}' declares feature.toml but no module.rs beside it (PSD 3.2 requires both)",
                dir.display()
            );
        }
        let raw = std::fs::read_to_string(entry.path())
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", entry.path().display()));
        let manifest: ManifestFile = toml::from_str(&raw).unwrap_or_else(|err| {
            panic!("invalid feature.toml at {}: {err}", entry.path().display())
        });

        let dir_rel = dir
            .strip_prefix("src")
            .expect("src prefix")
            .to_string_lossy()
            .to_string();
        let toml_rel = entry.path().to_string_lossy().to_string();
        println!("cargo:rerun-if-changed={toml_rel}");
        modules.push(DiscoveredModule {
            manifest,
            dir: dir_rel.replace('\\', "/"),
        });
    }
    modules.sort_by(|a, b| a.id().cmp(b.id()));
    modules
}

fn validate(modules: &[DiscoveredModule]) {
    let mut by_id: BTreeMap<&str, &DiscoveredModule> = BTreeMap::new();
    for module in modules {
        if by_id.insert(module.id(), module).is_some() {
            panic!(
                "duplicate module id '{}' discovered under src/features",
                module.id()
            );
        }
    }

    // Parent forest must exist and be structurally consistent.
    for module in modules {
        if let Some(parent) = module.parent() {
            let Some(parent_mod) = by_id.get(parent) else {
                panic!(
                    "module '{}' declares parent '{}' which was not discovered",
                    module.id(),
                    parent
                );
            };
            if !module.dir.starts_with(&parent_mod.dir) {
                panic!(
                    "module '{}' declares parent '{}' but its folder is not nested inside '{}'",
                    module.id(),
                    parent,
                    parent_mod.dir
                );
            }
        }
    }

    let disable_raw = env::var("SLACKMEM_DISABLE_MODULES").unwrap_or_default();
    let disabled: BTreeSet<&str> = disable_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let enabled: BTreeSet<&str> = modules
        .iter()
        .filter(|m| m.build_enabled() && !disabled.contains(m.id()))
        .map(|m| m.id())
        .collect();

    for module in modules.iter().filter(|m| m.build_enabled()) {
        // Mandatory deps must exist and be enabled.
        for dep in &module.manifest.dependencies.mandatory {
            if !enabled.contains(dep.as_str()) {
                panic!(
                    "Module '{}' declares mandatory dependency '{}' which is missing or disabled.",
                    module.id(),
                    dep
                );
            }
        }
        // An enabled child cannot hang under a disabled parent.
        if let Some(parent) = module.parent()
            && !enabled.contains(parent)
        {
            panic!(
                "Module '{}' has build-disabled parent '{}' and cannot be attached (disable it too).",
                module.id(),
                parent
            );
        }
        // Optional deps degrade gracefully with an informational note.
        for dep in &module.manifest.dependencies.optional {
            if !enabled.contains(dep.as_str()) {
                println!(
                    "cargo:warning=module '{}': optional dependency '{}' not present; degrading gracefully",
                    module.id(),
                    dep
                );
            }
        }
    }

    // Cycle detection over mandatory dependency edges (parents are a forest
    // by the prefix rule above, so cycles can only arrive through deps).
    let mut state: BTreeMap<String, u8> = BTreeMap::new(); // 0 = unvisited, 1 = in-stack, 2 = done
    for module in modules {
        visit(module.id(), &by_id, &enabled, &mut state);
    }

    fn visit(
        id: &str,
        by_id: &BTreeMap<&str, &DiscoveredModule>,
        enabled: &BTreeSet<&str>,
        state: &mut BTreeMap<String, u8>,
    ) {
        match state.get(id).copied() {
            Some(2) => return,
            Some(1) => panic!("circular dependency detected involving module '{id}'"),
            _ => {}
        }
        state.insert(id.to_string(), 1);
        if let Some(module) = by_id.get(id) {
            for dep in module
                .manifest
                .dependencies
                .mandatory
                .iter()
                .filter(|d| enabled.contains(d.as_str()))
            {
                visit(dep, by_id, enabled, state);
            }
        }
        state.insert(id.to_string(), 2);
    }
}

/// Topological order: parents before children, mandatory deps before
/// dependents, ties broken by module ID for deterministic output.
fn topo_order(modules: &[DiscoveredModule]) -> Vec<usize> {
    let id_to_index: BTreeMap<&str, usize> = modules
        .iter()
        .enumerate()
        .map(|(i, m)| (m.id(), i))
        .collect();
    let mut edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut indegree: BTreeMap<usize, usize> = BTreeMap::new();

    for (i, module) in modules.iter().enumerate() {
        indegree.entry(i).or_insert(0);
        let mut deps: Vec<&str> = module
            .manifest
            .dependencies
            .mandatory
            .iter()
            .map(String::as_str)
            .collect();
        if let Some(parent) = module.parent() {
            deps.push(parent);
        }
        for dep in deps {
            if let Some(&j) = id_to_index.get(dep)
                && j != i
                && edges.entry(j).or_default().insert(i)
            {
                *indegree.entry(i).or_insert(0) += 1;
            }
        }
    }

    // Ready set: min-heap semantics via sorted BTreeSet keyed by (depth, id)
    // is unnecessary — BTreeSet of indices with id-based tie-breaking.
    let mut ready: BTreeSet<(usize, &str)> = indegree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(&i, _)| (i, modules[i].id()))
        .collect();
    let mut order = Vec::with_capacity(modules.len());
    while let Some(&(_, id)) = ready.iter().next() {
        ready.remove(&(id_to_index[id], id));
        let i = id_to_index[id];
        order.push(i);
        if let Some(children) = edges.get(&i) {
            for &child in children {
                let deg = indegree.get_mut(&child).expect("indegree tracked");
                *deg -= 1;
                if *deg == 0 {
                    ready.insert((child, modules[child].id()));
                }
            }
        }
    }
    if order.len() != modules.len() {
        panic!("circular dependency detected among src/features modules");
    }
    order
}

/// Directory tree mirroring `src/features` for nested codegen.
struct Node {
    children: BTreeMap<String, Node>,
    module: Option<usize>,
}

impl Node {
    fn new() -> Self {
        Self {
            children: BTreeMap::new(),
            module: None,
        }
    }

    fn insert(&mut self, components: &[&str], module_index: usize) {
        let mut node = self;
        for component in components {
            node = node
                .children
                .entry((*component).to_string())
                .or_insert_with(Node::new);
        }
        node.module = Some(module_index);
    }
}

fn codegen(modules: &[DiscoveredModule], order: &[usize]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// @generated by build.rs from src/features/**/feature.toml — DO NOT EDIT."
    );
    let _ = writeln!(
        out,
        "// Convention: every module's `module.rs` exposes `pub fn new() -> Self` and"
    );
    let _ = writeln!(
        out,
        "// may reference its own `MANIFEST_*` static via `crate::features::<path>::MANIFEST_*`."
    );
    let _ = writeln!(out);

    // Build the directory tree (components relative to src/features).
    let mut root = Node::new();
    for (index, module) in modules.iter().enumerate() {
        let rel = module
            .dir
            .strip_prefix("features/")
            .unwrap_or(module.dir.as_str());
        let components: Vec<&str> = rel.split('/').filter(|c| !c.is_empty()).collect();
        root.insert(&components, index);
    }

    // Emit the nested module tree.
    let _ = writeln!(out, "#[allow(clippy::all)] // generated code");
    let _ = writeln!(out, "pub mod features {{");
    for (name, child) in &root.children {
        emit_node(name, child, "features", modules, &mut out);
    }
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);

    // Emit `build_module_tree()` in topological order.
    let _ = writeln!(out, "/// Instantiate the discovered module tree (PSD 3.2).");
    let _ = writeln!(
        out,
        "pub fn build_module_tree() -> crate::core::module_registry::ModuleRegistry {{"
    );
    let enabled_order: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&i| modules[i].build_enabled())
        .collect();

    if enabled_order.is_empty() {
        // No features discovered yet (pre-P1-04 bootstrap state).
        let _ = writeln!(
            out,
            "    crate::core::module_registry::ModuleRegistry::new()"
        );
        let _ = writeln!(out, "}}");
        return out;
    }

    // `attach_child`/`as_manager` are trait methods: bring the trait in scope
    // for the generated wiring below.
    let _ = writeln!(out, "    use crate::core::module_registry::FeatureModule;");
    let _ = writeln!(
        out,
        "    let mut registry = crate::core::module_registry::ModuleRegistry::new();"
    );
    for &i in &enabled_order {
        let module = &modules[i];
        let local = format!("m_{}", sanitize_ident(module.id()));
        // Only managers that receive children need `mut`; leaves bind immutably
        // (clippy denies redundant `mut` in the generated wiring too).
        let has_children = enabled_order
            .iter()
            .any(|&j| modules[j].parent() == Some(module.id()));
        let binding = if has_children { "let mut" } else { "let" };
        let _ = writeln!(
            out,
            "    {binding} {local} = {}::module::{}::new();",
            module.mod_path(),
            module.manifest.module.entry_struct
        );
    }
    // Attach children to their parents first (parents exist before children
    // by topological order), then attach roots to the registry.
    for &i in &enabled_order {
        let module = &modules[i];
        let Some(parent) = module.parent() else {
            continue;
        };
        let parent_local = format!("m_{}", sanitize_ident(parent));
        let local = format!("m_{}", sanitize_ident(module.id()));
        let _ = writeln!(
            out,
            "    {parent_local}.as_manager().expect(\"module '{parent}' must be a FeatureManager to own '{}'\").attach_child(Box::new({local})).expect(\"attach '{}' into '{parent}'\");",
            module.id(),
            module.id(),
        );
    }
    for &i in &enabled_order {
        let module = &modules[i];
        if module.parent().is_some() {
            continue;
        }
        let local = format!("m_{}", sanitize_ident(module.id()));
        let _ = writeln!(out, "    registry.attach_root(Box::new({local}));");
    }
    let _ = writeln!(out, "    registry");
    let _ = writeln!(out, "}}");

    out
}

fn emit_node(
    name: &str,
    node: &Node,
    parent_rel: &str,
    modules: &[DiscoveredModule],
    out: &mut String,
) {
    let rel = format!("{parent_rel}::{name}");
    let _ = writeln!(out, "    pub mod {name} {{");
    if let Some(index) = node.module {
        let module = &modules[index];
        let ident = manifest_static_ident(module.id());
        let kind = if module.manifest.module.kind == "feature" {
            "ModuleKind::Feature"
        } else {
            "ModuleKind::Subfeature"
        };
        let parent_static = match module.parent() {
            Some(p) => format!("Some(\"{p}\")"),
            None => "None".to_string(),
        };
        let static_list = |values: &[String]| {
            values
                .iter()
                .map(|v| format!("\"{v}\""))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = writeln!(
            out,
            "        pub static {ident}: crate::core::module_registry::ModuleManifest = crate::core::module_registry::ModuleManifest {{"
        );
        let _ = writeln!(out, "            id: \"{}\",", module.manifest.module.id);
        let _ = writeln!(
            out,
            "            name: \"{}\",",
            module.manifest.module.name
        );
        let _ = writeln!(
            out,
            "            version: \"{}\",",
            module.manifest.module.version
        );
        let _ = writeln!(
            out,
            "            kind: crate::core::module_registry::{kind},"
        );
        let _ = writeln!(out, "            parent: {parent_static},");
        let _ = writeln!(
            out,
            "            entry_struct: \"{}\",",
            module.manifest.module.entry_struct
        );
        let _ = writeln!(
            out,
            "            build_enabled: {},",
            module.manifest.lifecycle.build_enabled
        );
        let _ = writeln!(
            out,
            "            runtime_enabled_by_default: {},",
            module.manifest.lifecycle.runtime_enabled_by_default
        );
        let _ = writeln!(
            out,
            "            removable: {},",
            module.manifest.lifecycle.removable
        );
        let _ = writeln!(
            out,
            "            mandatory_deps: &[{}],",
            static_list(&module.manifest.dependencies.mandatory)
        );
        let _ = writeln!(
            out,
            "            optional_deps: &[{}],",
            static_list(&module.manifest.dependencies.optional)
        );
        let _ = writeln!(
            out,
            "            provides: &[{}],",
            static_list(&module.manifest.capabilities.provides)
        );
        let _ = writeln!(
            out,
            "            ui_slots: &[{}],",
            static_list(&module.manifest.capabilities.ui_slots)
        );
        let _ = writeln!(out, "        }};");

        // include! expands the generated file at $OUT_DIR, so nested #[path]
        // attributes resolve relative to OUT_DIR — always emit absolute paths
        // anchored at the crate manifest root.
        let manifest_root =
            env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set by cargo");
        let module_rs = Path::new(&manifest_root)
            .join("src")
            .join(&module.dir)
            .join("module.rs");
        let _ = writeln!(out, "        #[path = \"{}\"]", module_rs.display());
        let _ = writeln!(out, "        pub mod module;");
        let shared = Path::new(&manifest_root)
            .join("src")
            .join(&module.dir)
            .join("shared/mod.rs");
        if shared.is_file() {
            let _ = writeln!(out, "        #[path = \"{}\"]", shared.display());
            let _ = writeln!(out, "        pub mod shared;");
        }
    }
    for (child_name, child) in &node.children {
        emit_node(child_name, child, &rel, modules, out);
    }
    let _ = writeln!(out, "    }}");
}

fn main() {
    println!("cargo:rerun-if-changed=src/features");

    let discovered = discover();
    validate(&discovered);
    // `build_enabled = false` (or SLACKMEM_DISABLE_MODULES) excludes a module
    // completely from the compiled binary (PSD 3.1).
    let modules: Vec<DiscoveredModule> = discovered
        .into_iter()
        .filter(|m| m.build_enabled())
        .collect();
    let order = topo_order(&modules);
    let generated = codegen(&modules, &order);

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR set by cargo");
    let out_path = PathBuf::from(&out_dir).join("generated_registry.rs");
    std::fs::write(&out_path, generated)
        .unwrap_or_else(|err| panic!("failed to write {}: {err}", out_path.display()));

    println!(
        "cargo:rustc-env=SLACKMEM_DISCOVERED_MODULES={}",
        modules.len()
    );
}
