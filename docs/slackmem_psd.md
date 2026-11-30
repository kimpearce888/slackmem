# Product Specification Document (PSD): SlackMem
## Engineering & Implementation Specification (Recursive Hierarchical Modular Architecture)

| Document Field | Value |
| :--- | :--- |
| **Product Name** | SlackMem |
| **Document Version** | 2.0 (Recursive Modular Architecture — Engineering-Locked) |
| **Companion Document** | `slackmem_prd.md` (v1.0) |
| **Architectural Standard** | Hierarchical Feature Independence (Recursive Plugin-Style Modules) |
| **Target Platform** | Linux x86_64 & aarch64 (Wayland & X11; glibc 2.38+) |
| **Toolchain** | Rust Edition 2024 (MSRV 1.88+), GTK 4.14+, Libadwaita 1.5+ |
| **Binary Output** | Single native Linux executable: `slackmem` |

---

## 1. Mandatory Architectural Law: Hierarchical Feature Independence

All engineers and AI coding agents contributing to SlackMem **must** enforce the following non-negotiable architectural standard at every level of the application hierarchy:

1. **Recursive Modularity:** Every main feature, subfeature, and independently identifiable capability follows the exact same modular structure recursively. There is no special-case wiring for top-level features versus nested subfeatures.
2. **Parent-as-Manager Contract:** A parent module acts strictly as a **manager, coordinator, and integration point** for its child modules. A parent module must **never** contain the internal implementation logic of its children or directly import their private internals.
3. **Full Vertical-Slice Ownership:** Every leaf or feature module owns its complete vertical slice as applicable:
   * `frontend/` — Relm4/GTK4 views, preferences sections, status pills, dialogs, and widgets.
   * `backend/` — Core domain processing, workers, state machines, and data operations (including its own SQLite migrations and queries).
   * `services/` — External protocol clients, adapters, and background tasks.
   * `assets/` — Icons, UI templates, prompt templates, and JSON schemas.
   * `tests/` — Independent unit and integration tests runnable in isolation.
4. **Six Mandatory Boundaries per Module:** Every module must expose:
   * A clearly defined trait/message **interface**.
   * Explicitly **declared dependencies** in `feature.toml` (`mandatory` vs. `optional`).
   * Independent **build-time and runtime enable/disable controls**.
   * **Independent tests**.
   * A clean **replacement boundary** (swap implementation folder without touching siblings or parent).
   * A clean **removal boundary** (delete folder without editing unrelated files).
5. **Narrowest Shared Layer Principle:** Shared data structures, traits, and helpers must live in the narrowest enclosing `shared/` directory (e.g., `features/collection/shared/`), never duplicated across siblings and never hoisted into `core/` unless genuinely required across unrelated top-level features.
6. **Practical Granularity Boundary:** Do not turn trivial helpers or utility functions into standalone modules. A module boundary must represent an **independently identifiable capability** that a developer would realistically maintain, replace, disable, or remove (e.g., `ollama/`, `desktop_cache/`, `reranker/`, `timelines/`).

---

## 2. Recursive Repository & Folder Structure

SlackMem compiles as a single native Rust package driven by `build.rs` recursive module discovery. Adding, replacing, or deleting any feature or subfeature folder requires **zero manual edits** to `main.rs` or any parent `module.rs`.

```text
slackmem/
├── Cargo.toml                                # Root manifest & locked dependencies
├── build.rs                                  # Recursive feature.toml scanner & registry codegen
├── packaging/
│   ├── deb/                                  # cargo-deb control & .desktop entry
│   ├── rpm/                                  # cargo-generate-rpm spec
│   ├── arch/PKGBUILD                         # AUR native build script
│   └── appimage/                             # AppDir + linuxdeploy GTK4 recipe
└── src/
    ├── main.rs                               # Entry point: boots ApplicationManager + generated registry
    │
    ├── core/                                 # Minimal global kernel (zero feature logic)
    │   ├── application/                      # App lifecycle, AdwApplicationWindow & dynamic UI slot host
    │   ├── module_registry/                  # FeatureModule/FeatureManager traits, DAG resolver, toggles
    │   ├── communication/                    # Typed Event Bus, Command Bus, UI Slot Contribution API
    │   └── shared_services/                  # config.toml store, oo7 keyring, SQLCipher pool, base D-Bus/ashpd
    │
    └── features/                             # Recursively discovered feature tree
        │
        ├── collection/                       # MAIN FEATURE 1: API-Less Slack Collection
        │   ├── feature.toml
        │   ├── module.rs                     # Collection Feature Manager
        │   ├── shared/                       # Canonical Slack types, normalizer, core message SQL schema, rate limiter
        │   └── subfeatures/
        │       ├── desktop_cache/            # Stage 1: Linux Slack Desktop LevelDB/IndexedDB importer
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/             # "Import Slack Desktop Cache" row in Sync Preferences
        │       │   ├── backend/              # Read-only cache copy & Snappy/LevelDB parser
        │       │   └── tests/
        │       ├── cdp_auth/                 # Stage 2: One-shot chromiumoxide SSO/2FA auth
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/             # "Sign In to Slack" dialog & status banner
        │       │   ├── backend/              # Ephemeral browser launch, token capture, /tmp wipe
        │       │   └── tests/
        │       ├── history_backfill/         # Stage 3a: Paced HTTP backfill & thread_sync_queue
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/             # Channel ON/OFF toggles & Sync Speed selector
        │       │   ├── backend/              # Token-bucket paginator, sync_state checkpoints
        │       │   └── tests/
        │       └── realtime_sync/            # Stage 3b: Persistent WebSocket live event stream
        │           ├── feature.toml
        │           ├── module.rs
        │           ├── frontend/             # Live sync health pill in sidebar Status Card
        │           ├── backend/              # tokio-tungstenite client, edit/delete/reaction handlers
        │           └── tests/
        │
        ├── search/                           # MAIN FEATURE 2: Thread Reconstruction & Hybrid Search
        │   ├── feature.toml
        │   ├── module.rs                     # Search Feature Manager (RRF coordinator)
        │   ├── shared/                       # Thread-atomic & 15-min chunker, chunks schema, filter parser
        │   └── subfeatures/
        │       ├── lexical_fts/              # SQLite FTS5 BM25 index & query provider
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── backend/
        │       │   └── tests/
        │       ├── semantic_vector/          # In-process fastembed Qwen3-Embedding-0.6B + USearch HNSW
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── backend/
        │       │   ├── services/             # Background batch embedder & model download progress
        │       │   └── tests/
        │       ├── reranker/                 # In-process fastembed Qwen3-Reranker-0.6B cross-encoder
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── backend/
        │       │   └── tests/
        │       └── search_explorer/          # Search Nav View + Slide-over Thread Inspector Drawer
        │           ├── feature.toml
        │           ├── module.rs
        │           ├── frontend/             # Search view, filter pills, highlighted snippets, thread drawer
        │           ├── backend/              # Thread reconstruction query service
        │           └── tests/
        │
        ├── llm_providers/                    # MAIN FEATURE 3: External Local AI Server Integration
        │   ├── feature.toml
        │   ├── module.rs                     # LLM Provider Manager (hosts Preferences Tab 1 & active routing)
        │   ├── shared/                       # LlmProvider trait, ChatRequest, SSE parser, JSON fallback machine
        │   └── subfeatures/
        │       ├── ollama/                   # Native /api/tags & /api/chat (options.num_ctx, native format)
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/             # Ollama preset metadata & status hint
        │       │   ├── services/             # OllamaProvider HTTP/SSE implementation
        │       │   └── tests/
        │       ├── lm_studio/                # /api/v1/models + /v1/chat/completions + optional Bearer auth
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/
        │       │   ├── services/
        │       │   └── tests/
        │       ├── unsloth_studio/           # :8888/:8000 probe, mandatory sk-unsloth- key, enable_tools: false
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/             # Setup hint & required API key indicator
        │       │   ├── services/
        │       │   └── tests/
        │       └── custom_openai/            # Generic OpenAI /v1 client (llama-server, vLLM, LAN)
        │           ├── feature.toml
        │           ├── module.rs
        │           ├── frontend/
        │           ├── services/
        │           └── tests/
        │
        ├── assistant/                        # MAIN FEATURE 4: Grounded Q&A & Synthesis
        │   ├── feature.toml
        │   ├── module.rs                     # Assistant Feature Manager (hosts Ask View & mode selector)
        │   ├── shared/                       # <slack_transcript> framing, [Mx] verifier, abstention gate, token budgeter
        │   └── subfeatures/
        │       ├── direct_qa/                # Direct Q&A mode, streaming Markdown, clickable [Mx] & slack:// links
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/
        │       │   ├── backend/
        │       │   ├── assets/               # Prompt template
        │       │   └── tests/
        │       ├── decision_discovery/       # Decision-focused query mode & reaction consensus framing
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── backend/
        │       │   ├── assets/
        │       │   └── tests/
        │       └── discussion_summary/       # Multi-thread trade-off & disagreement synthesis mode
        │           ├── feature.toml
        │           ├── module.rs
        │           ├── backend/
        │           ├── assets/
        │           └── tests/
        │
        ├── intelligence/                     # MAIN FEATURE 5: Autonomous Knowledge Extraction & Timelines
        │   ├── feature.toml
        │   ├── module.rs                     # Intelligence Manager (hosts Preferences Tab 3 & Inbox shell)
        │   ├── shared/                       # Settled-thread gate, UPower/idle D-Bus monitor, knowledge schema
        │   └── subfeatures/
        │       ├── decisions/                # Decision extractor, bitemporal superseding, Decisions Inbox tab
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/
        │       │   ├── backend/
        │       │   ├── assets/
        │       │   └── tests/
        │       ├── action_items/             # Action item & owner extractor, "Assigned to Me" Inbox tab
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/
        │       │   ├── backend/
        │       │   ├── assets/
        │       │   └── tests/
        │       ├── risks/                    # Risk & blocker extractor, Risks Inbox tab
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/
        │       │   ├── backend/
        │       │   ├── assets/
        │       │   └── tests/
        │       ├── open_questions/           # Unresolved question extractor, Open Questions Inbox tab
        │       │   ├── feature.toml
        │       │   ├── module.rs
        │       │   ├── frontend/
        │       │   ├── backend/
        │       │   ├── assets/
        │       │   └── tests/
        │       └── timelines/                # Topic clustering, topics schema, chronological Timelines Nav View
        │           ├── feature.toml
        │           ├── module.rs
        │           ├── frontend/
        │           ├── backend/
        │           ├── assets/
        │           └── tests/
        │
        └── workspace_ux/                     # MAIN FEATURE 6: Onboarding, Storage & Privacy
            ├── feature.toml
            ├── module.rs                     # Workspace UX Manager
            └── subfeatures/
                ├── onboarding/               # 3-step AdwNavigationView first-run wizard
                │   ├── feature.toml
                │   ├── module.rs
                │   ├── frontend/
                │   └── tests/
                └── storage_privacy/          # Preferences Tab 4: disk meter, backup, wipe, background portal
                    ├── feature.toml
                    ├── module.rs
                    ├── frontend/
                    ├── backend/
                    └── tests/
```

---

## 3. Compile-Time Auto-Discovery (`build.rs`) & `feature.toml` Contract

### 3.1 Standardized `feature.toml` Manifest Schema

Every feature and subfeature directory **must** contain a `feature.toml` manifest declaring its identity, interface role, enablement defaults, and dependency boundaries:

```toml
[module]
id = "llm_providers.unsloth_studio"         # Dot-delimited hierarchical ID
name = "Unsloth Studio Provider"
version = "1.0.0"
kind = "subfeature"                         # "feature" | "subfeature"
parent = "llm_providers"                    # Omit or null for top-level features
entry_struct = "UnslothStudioModule"        # Struct in module.rs implementing FeatureModule

[lifecycle]
build_enabled = true                        # Set false to exclude completely from compiled binary
runtime_enabled_by_default = true           # Default toggle state in config.toml
removable = true                            # Declares safe removal without breaking parent

[dependencies]
mandatory = ["llm_providers"]               # Hard requirement: compile fails if missing/build-disabled
optional = []                               # Soft requirement: degrades gracefully if absent

[capabilities]
provides = ["llm_provider:unsloth_studio"]  # Capability tokens exposed to parent manager
ui_slots = ["preferences.ai_server.preset"] # UI extension points contributed by this module
```

### 3.2 `build.rs` Recursive Discovery & Codegen Pipeline

During every `cargo build` or `cargo test`, `build.rs` executes the following deterministic pipeline:

1. **Recursive Filesystem Walk:** Walks `src/features/` to arbitrary nesting depth, locating every directory containing `feature.toml` and `module.rs`.
2. **Cargo Invalidation Directives:** Emits `cargo:rerun-if-changed=src/features` and individual `cargo:rerun-if-changed=<dir>` / `cargo:rerun-if-changed=<feature.toml>` directives so adding, deleting, or editing any folder automatically re-triggers code generation.
3. **Compile-Time Dependency Validation:**
   * Builds a directed acyclic graph (DAG) of all discovered modules where `build_enabled = true` (overridable via environment variable `SLACKMEM_DISABLE_MODULES=id1,id2`).
   * Rejects circular dependencies at compile time.
   * If any included module lists a `mandatory` dependency that is missing or build-disabled, `build.rs` aborts compilation with an explicit message identifying the exact consumer and missing dependency.
   * Missing `optional` dependencies emit a compile-time informational note and pass cleanly.
4. **Topological Registration Codegen (`$OUT_DIR/generated_modules.rs`):**
   * Emits nested Rust modules using `#[path = ".../module.rs"]` and `#[path = ".../shared/mod.rs"]` declarations so no parent file ever hardcodes `mod child;` statements.
   * Emits `pub fn build_module_tree() -> ModuleRegistry` instantiating every enabled module in topological dependency order and invoking `parent.attach_child(child_box)` recursively down the tree.
   * Included cleanly in `src/main.rs` via `include!(concat!(env!("OUT_DIR"), "/generated_modules.rs"));`.

---

## 4. Core Kernel & Hierarchy of Managers (`src/core/`)

`src/core/` contains **zero** Slack-specific, search-specific, or LLM-specific business logic. It provides only the recursive plugin runtime, communication channels, UI slot host, and minimal OS-level services.

### 4.1 Recursive Module & Manager Traits (`core/module_registry/`)

```rust
#[async_trait::async_trait]
pub trait FeatureModule: Send + Sync {
    /// Static metadata loaded from feature.toml
    fn manifest(&self) -> &'static ModuleManifest;

    /// Optional SQLite schema migrations owned exclusively by this module
    fn migrations(&self) -> Vec<ModuleMigration> { vec![] }

    /// Lifecycle hooks called by parent manager
    async fn init(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError>;
    async fn start(&mut self, ctx: &ModuleContext) -> Result<(), ModuleError>;
    async fn stop(&mut self) -> Result<(), ModuleError>;

    /// Runtime enable/disable transition without restarting the app
    async fn set_enabled(&mut self, enabled: bool, ctx: &ModuleContext) -> Result<(), ModuleError>;

    /// Optional UI contributions (Nav tabs, Preferences tabs/rows, Status pills, Drawers)
    fn register_ui(&self, slots: &mut UiSlotRegistry) {}

    /// If this module manages child subfeatures, return itself as a FeatureManager
    fn as_manager(&mut self) -> Option<&mut dyn FeatureManager> { None }
}

pub trait FeatureManager: FeatureModule {
    /// Called by generated registry during bootstrap to attach discovered children
    fn attach_child(&mut self, child: Box<dyn FeatureModule>) -> Result<(), ModuleError>;

    /// Query active child modules by ID or capability token
    fn children(&self) -> &[Box<dyn FeatureModule>];
    fn active_children_with_capability(&self, cap: &str) -> Vec<&dyn FeatureModule>;
}
```

### 4.2 Hierarchical Communication Architecture (`core/communication/`)

Modules never call sibling internal structs directly. All cross-module interaction flows through three strictly typed mechanisms:

1. **Parent-Child Capability Interfaces:** A parent manager coordinates its direct children through domain traits defined in the parent's `shared/` folder (e.g., `LlmProvidersManager` talks to `ollama`, `lm_studio`, `unsloth_studio`, and `custom_openai` exclusively via `features/llm_providers/shared/LlmProvider`).
2. **Typed Event Bus (`EventBus`):** Backed by `tokio::sync::broadcast` for decoupled asynchronous pub/sub across top-level features:
   * `CollectionEvent::MessagesIngested { channel_id, message_ids }` $\to$ consumed by `search` (chunking/indexing).
   * `CollectionEvent::MessageMutated { message_id, is_deleted }` $\to$ consumed by `search` (dirty/purge) and `intelligence`.
   * `SearchEvent::ChunksIndexed { chunk_ids }` $\to$ consumed by `intelligence` (settled-thread queue).
   * `LlmEvent::ActiveProviderChanged { preset, model_id, context_window }` $\to$ consumed by `assistant`, `intelligence`, and sidebar Status Card.
   * `SystemEvent::PowerStateChanged { on_battery }` & `SystemEvent::IdleStateChanged { is_idle }` $\to$ consumed by `intelligence`.
3. **Typed Command Bus (`CommandBus`):** Request/response service dispatch for cross-feature queries without tight coupling:
   * `SearchCommand::HybridRetrieve { query, filters, max_tokens } -> Vec<RankedChunk>` (invoked by `assistant` and `intelligence`).
   * `LlmCommand::StreamChat(ChatRequest) -> TokenStream` and `LlmCommand::CompleteJson(JsonExtractionRequest) -> Value` (invoked by `assistant` and `intelligence`).
   * `UiCommand::OpenThreadDrawer { workspace_id, channel_id, highlight_ts }` (invoked by `assistant`, `search_explorer`, `intelligence`, and `timelines`).

### 4.3 Dynamic UI Slot Registry (`core/application/`)

The root `AdwApplicationWindow` shell does not hardcode pages or preference tabs. Instead, it exposes typed extension slots into which enabled modules register their Relm4 components at startup:

| Slot ID | GTK4/Libadwaita Host Container | Populated By (When Present & Enabled) |
| :--- | :--- | :--- |
| `nav.primary` | Left `AdwNavigationSplitView` sidebar + `GtkStack` | `assistant` (Ask), `search.search_explorer` (Search), `intelligence` (Knowledge Inbox), `intelligence.timelines` (Timelines) |
| `sidebar.status` | Bottom Status Card in left sidebar | `collection.realtime_sync` (Sync pill), `llm_providers` (AI Server pill) |
| `drawer.inspector` | Right `AdwOverlaySplitView` slide-over pane | `search.search_explorer` (Thread Inspector Drawer) |
| `preferences.page` | `AdwPreferencesDialog` top-level tabs | `llm_providers` (Tab 1: AI Server), `collection` (Tab 2: Slack Sync), `intelligence` (Tab 3: Intelligence), `workspace_ux.storage_privacy` (Tab 4: Storage & Privacy) |
| `preferences.<tab>.section` | `AdwPreferencesGroup` rows inside a parent's tab | Subfeatures (`desktop_cache`, `cdp_auth`, `history_backfill`, `ollama`, `unsloth_studio`, `decisions`, `action_items`, etc.) |
| `modal.onboarding` | Startup modal trigger | `workspace_ux.onboarding` (3-step wizard when unconfigured) |

### 4.4 Minimal Global Shared Services (`core/shared_services/`)

Only four genuinely cross-cutting platform services reside in `core/shared_services/`:
* **`ConfigStore`:** Atomic read/write for `$XDG_CONFIG_HOME/slackmem/config.toml` (namespaced per module ID, including `[modules.<id>] enabled = true|false`).
* **`SecretStore`:** `oo7` wrapper over Linux Secret Service (GNOME Keyring / KDE KWallet) under `application = "io.slackmem.SlackMem"`.
* **`DatabaseHost`:** Owns the AES-256 SQLCipher `rusqlite` connection pool (`memory.db`, WAL mode, `synchronous = NORMAL`, `mmap_size = 268435456`, `cache_size = -64000`) and executes versioned migrations contributed by active modules in topological order.
* **`LinuxSystemBridge`:** Shared D-Bus (`zbus`) connection for `org.freedesktop.UPower`, Wayland `ext-idle-notify-v1` / `org.gnome.Mutter.IdleMonitor` / `org.freedesktop.ScreenSaver`, and XDG portals (`ashpd`) for notifications and background autostart.

---

## 5. Locked Dependencies, Configuration & Secret Schemas

### 5.1 Root `Cargo.toml` Manifest

```toml
[package]
name = "slackmem"
version = "1.0.0"
edition = "2024"
rust-version = "1.88"
license = "MIT"
build = "build.rs"

[build-dependencies]
serde = { version = "1.0", features = ["derive"] }
toml = "0.8"
walkdir = "2.5"

[dependencies]
async-trait = "0.1"
tokio = { version = "1.45", features = ["full"] }
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "json", "stream", "cookies"] }
tokio-tungstenite = { version = "0.26", features = ["rustls-tls-webpki-roots"] }
rusqlite = { version = "0.42.0", features = ["bundled-sqlcipher-vendored-openssl", "modern_sqlite"] }
usearch = "2.17"
fastembed = { version = "7.8.0", default-features = false, features = ["qwen3-text", "hf-hub"] }
chromiumoxide = { version = "0.9.1", default-features = false, features = ["tokio-runtime"] }
relm4 = { version = "0.11.0", features = ["libadwaita"] }
relm4-components = "0.11.0"
gtk4 = { version = "0.9", features = ["v4_14"] }
libadwaita = { version = "0.7", features = ["v1_5"] }
oo7 = { version = "0.4", default-features = false, features = ["tokio", "native_crypto"] }
ashpd = { version = "0.11", default-features = false, features = ["tokio"] }
zbus = "5.5"
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
toml = "0.8"
chrono = { version = "0.4", features = ["serde"] }
regex = "1.11"
sha2 = "0.10"
thiserror = "2.0"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
```

### 5.2 Modular Configuration Schema (`~/.config/slackmem/config.toml`)

Each module reads and writes strictly within its own `[modules."<module_id>"]` table, ensuring removing a module leaves zero broken configuration deserialization:

```toml
[modules."llm_providers"]
enabled = true
active_preset = "lm_studio"
active_model = "qwen3-14b-instruct"
answer_style = "balanced"             # "strict_brief" | "balanced" | "deep_reasoning"
memory_window = "medium_16k"          # "small_8k" | "medium_16k" | "large_32k"
request_timeout_secs = 120
force_json_fallback = false

[modules."llm_providers.lm_studio"]
enabled = true
base_url = "http://127.0.0.1:1234"

[modules."collection.history_backfill"]
enabled = true
speed = "gentle"                      # "gentle" | "normal" | "paused"

[modules."intelligence"]
enabled = true
only_when_idle = true
idle_threshold_secs = 300
pause_on_battery = true
settled_thread_delay_secs = 7200      # 2 hours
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
```

### 5.3 Linux Secret Service Schema (`oo7`)

| Secret Attribute `key` | Owner Module | Value Format & Lifecycle |
| :--- | :--- | :--- |
| `db_master_key` | `core/shared_services` | 64-char hex (32 random CSPRNG bytes); passed to `PRAGMA key = "x'<hex>'"` |
| `slack_xoxc:<workspace_id>` | `collection.cdp_auth` | `xoxc-...` session token; overwritten on re-auth |
| `slack_xoxd:<workspace_id>` | `collection.cdp_auth` | `xoxd-...` URL-decoded `d` cookie; overwritten on re-auth |
| `llm_api_key:<provider_id>` | `llm_providers.*` | Bearer token (e.g., `sk-unsloth-...`); zeroized on drop |

---

## 6. Recursive Feature Specifications (Vertical Slices)

### 6.1 Main Feature: `collection` (API-Less Slack Collection)

* **Manager (`features/collection/module.rs`):** Owns Preferences Tab 2 (`Slack Sync`), registers the core Slack SQLite tables (`workspaces`, `channels`, `users`, `messages`, `reactions`, `sync_state`, `thread_sync_queue`), coordinates attached ingestion subfeatures, and publishes `CollectionEvent` messages on the Event Bus.
* **Shared Layer (`features/collection/shared/`):** Canonical Slack payload types, idempotent `(workspace_id, channel_id, ts)` upsert repository, markup/mention normalizer (`<@U...>` $\to$ `@username`, `<#C...|name>` $\to$ `#name`), and per-workspace token-bucket rate limiter.
* **Subfeatures:**
  1. **`collection.desktop_cache`** (`optional`): Probes `~/.config/Slack`, `~/.var/app/com.slack.Slack/config/Slack`, and `~/snap/slack/current/.config/Slack`. Copies LevelDB/IndexedDB folders to `/tmp/slackmem-cache-<pid>` to avoid lock contention, decodes Snappy-compressed V8 payloads into normalized messages, and deletes the temporary copy. Contributes the **"Import Local Slack Cache"** row to Sync Preferences.
  2. **`collection.cdp_auth`** (`optional` for cache-only browsing; `mandatory` for network sync): Discovers system Chromium/Chrome/Brave/Edge, launches an ephemeral profile under `/tmp/slackmem-auth-<uuid>` (mode `0700`) via `chromiumoxide 0.9.1`, polls `localStorage.localConfig_v2` for `xoxc-` and CDP `Network.getCookies` for `d` (`xoxd-`), validates via `/api/auth.test`, saves secrets to `oo7`, and immediately terminates Chromium and wipes `/tmp`. Contributes **"Sign In / Re-Authenticate"** UI.
  3. **`collection.history_backfill`** (`optional`, depends on `collection.cdp_auth`): Paginates `conversations.list`, `users.list`, `conversations.history`, and `conversations.replies` using `Authorization: Bearer <xoxc>` + `Cookie: d=<xoxd>`. Enforces *Gentle* ($2000\text{ ms} \pm 700\text{ ms}$ jitter) or *Normal* ($1200\text{ ms} \pm 300\text{ ms}$) pacing, honors `HTTP 429` `Retry-After` + $3\text{–}8\text{ s}$ safety margin (auto-downgrading after 3 consecutive 429s), and atomically commits `sync_state` checkpoints per page. Contributes the searchable **Channel ON/OFF List** and **Sync Speed** controls.
  4. **`collection.realtime_sync`** (`optional`, depends on `collection.cdp_auth`): Maintains a single persistent `tokio-tungstenite` WebSocket to Slack's real-time edge (`30s` ping, $2\text{s} \to 60\text{s}$ backoff). Handles `message`, `message_changed`, `message_deleted`, and `reaction_added`/`reaction_removed` live. On `invalid_auth`, pauses sync and fires an `ashpd` desktop notification. Contributes the live **Sync Status Pill** to the sidebar.

### 6.2 Main Feature: `search` (Thread Reconstruction & Hybrid Search)

* **Manager (`features/search/module.rs`):** Subscribes to `CollectionEvent`, handles `SearchCommand::HybridRetrieve`, orchestrates whichever retrieval subfeatures are present/enabled, and fuses results via Reciprocal Rank Fusion ($k = 60$):
  $$RRF(c) = \sum_{s \in \text{active\_scorers}} \frac{1}{60 + rank_s(c)}$$
  Gracefully falls back to pure FTS5 if `semantic_vector` is disabled/removed, or skips reranking if `reranker` is removed.
* **Shared Layer (`features/search/shared/`):** Owns the `chunks` SQLite schema, metadata filter parser (`#channel`, `@person`, date bounds), and **Thread-Atomic Chunker**:
  * Threaded messages (`thread_ts IS NOT NULL`): Single chunk up to 1,800 tokens; mega-threads split into 1,550-token windows with 250-token overlap and the **parent message pinned at the top of every sub-chunk**.
  * Non-threaded channel messages: Partitioned by 15-minute silence gaps ($900{,}000\text{ ms}$) capped at 1,500 tokens.
  * Standardized chunk header (`Channel: #<name> | Date: YYYY-MM-DD | Participants: @u1, @u2`) + SHA-256 `content_hash` deduplication.
* **Subfeatures:**
  1. **`search.lexical_fts`** (`optional`): Owns `chunks_fts` virtual table (`porter unicode61`) and synchronous FTS5 BM25 Top-50 retrieval.
  2. **`search.semantic_vector`** (`optional`): Runs in-process `fastembed 7.8.0` `Qwen3TextEmbedding` (`Qwen/Qwen3-Embedding-0.6B`, MRL 512-dim L2-normalized) in batches of 64 and indexes into memory-mapped `usearch` HNSW (`vectors.usearch`, `ScalarKind::F16`, `MetricKind::Cos`, $M=16$, $ef_{add}=128$, $ef_{search}=64$). Commits `chunks.vector_indexed_at` only after HNSW persistence.
  3. **`search.reranker`** (`optional`): Runs in-process `fastembed 7.8.0` `Qwen3Reranker` (`Qwen/Qwen3-Reranker-0.6B`) over Top-40 RRF candidates, selects chunks fitting the active Memory Window token budget, and **re-sorts final chunks chronologically (`start_ts_ms ASC`)**.
  4. **`search.search_explorer`** (`optional`): Contributes the **Search** primary navigation view (filter pills, snippet highlighting) and the slide-over **Thread Inspector Drawer** (`drawer.inspector` slot) listening to `UiCommand::OpenThreadDrawer`.

### 6.3 Main Feature: `llm_providers` (External Local AI Server Integration)

* **Manager (`features/llm_providers/module.rs`):** Owns Preferences Tab 1 (`AI Server`), renders the dynamically populated **Server App** dropdown from attached provider subfeatures, manages **"Connect & Load Models"** discovery, routes `LlmCommand::StreamChat` / `CompleteJson` to the active provider, and runs the shared JSON fallback state machine.
* **Shared Layer (`features/llm_providers/shared/`):** Defines the `LlmProvider` async trait, `ChatRequest`, `JsonExtractionRequest`, SSE decoder, and 2-attempt structured JSON fallback engine (native schema $\to$ markdown fence strip $\to$ explicit JSON-only retry + session-scoped capability cache).
* **Subfeatures (Each Independently Replaceable/Removable):**
  1. **`llm_providers.ollama`**: Default `http://127.0.0.1:11434`. Discovery via `GET /api/tags` + `POST /api/show`. Inference strictly via **native `POST /api/chat`** (never `/v1/chat/completions`) setting `options.num_ctx` (`8192` / `16384` / `32768`) and native `format` JSON Schema to eliminate silent 4K truncation. Hides API key field in Preferences.
  2. **`llm_providers.lm_studio`**: Default `http://127.0.0.1:1234`. Discovery via `GET /api/v1/models` (fallback `/v1/models`), reading `state` and `max_context_length`; optional `POST /api/v1/models/load` with `context_length` and `flash_attention: true`. Optional Bearer auth from `oo7`. Inference via `POST /v1/chat/completions` with `response_format: json_schema`.
  3. **`llm_providers.unsloth_studio`**: Default `http://127.0.0.1:8888` (auto-probes `:8000`). Enforces mandatory `Authorization: Bearer sk-unsloth-...` from `oo7` with inline UI setup hint. **Unconditionally injects `"enable_tools": false`** on every `/v1/chat/completions` request to block server-side host Python/bash/web tool execution.
  4. **`llm_providers.custom_openai`**: User-defined URL + optional Bearer token over standard OpenAI `/v1/models` and `/v1/chat/completions` (compatible with standalone `llama-server`, `vLLM`, or LAN endpoints).

### 6.4 Main Feature: `assistant` (Grounded Q&A & Synthesis)

* **Manager (`features/assistant/module.rs`):** Contributes the **Ask** primary navigation view, renders the mode selector dynamically from attached subfeatures, dispatches `SearchCommand::HybridRetrieve` and `LlmCommand::StreamChat`, and manages interactive streaming cancellation.
* **Shared Layer (`features/assistant/shared/`):**
  * Deterministic `[M1]..[Mn]` tag injector mapped to `HashMap<String, MessageRef>`.
  * Passive `<slack_transcript>...</slack_transcript>` prompt injection defense wrapper.
  * Memory Window token budgeter (`Small 8K` $\to$ 4K context; `Medium 16K` $\to$ 10K context; `Large 32K` $\to$ 22K context).
  * Hard abstention gate when `max(reranker_score) < 0.25`.
  * Post-generation `\[M(\d+)\]` citation verifier that binds valid tags to clickable GTK pills (`UiCommand::OpenThreadDrawer` + `slack://` deep links) and strips/flags invalid citations.
* **Subfeatures:**
  1. **`assistant.direct_qa`**: Direct grounded Q&A prompt template, streaming Markdown renderer, and inline citation pill component.
  2. **`assistant.decision_discovery`**: Specialized decision-audit mode highlighting owners, `✅`/`👍` consensus reactions, and chronological overrides.
  3. **`assistant.discussion_summary`**: Multi-thread synthesis mode extracting trade-offs, dissenting views, and open blockers.

### 6.5 Main Feature: `intelligence` (Autonomous Knowledge Extraction & Timelines)

* **Manager (`features/intelligence/module.rs`):** Contributes Preferences Tab 3 (`Intelligence`) and the **Knowledge Inbox** primary navigation view. Runs a concurrency-1 background extraction scheduler that yields immediately to interactive `assistant` queries and obeys Linux power/idle gates.
* **Shared Layer (`features/intelligence/shared/`):**
  * `zbus` battery gate (`org.freedesktop.UPower` `OnBattery`) and desktop idle gate (`ext-idle-notify-v1` / `Mutter.IdleMonitor` / `ScreenSaver`).
  * **Settled-Thread Signal Gate:** Enqueues only chunks where `now - end_ts >= 7200s`, distinct non-bot human authors $\ge 2$, and non-code words $\ge 40$ (or $\ge 15$ with explicit decision/action markers).
  * Owns `knowledge_items` and `knowledge_evidence` tables and enforces `confidence >= 0.75` plus non-empty verified `evidence_tags`.
* **Subfeatures (Each Independently Toggleable & Removable):**
  1. **`intelligence.decisions`**: Decision schema & extractor, **bitemporal superseding engine** (checks existing workspace decisions with cosine $> 0.80$ via `search` and marks reversed items `status = 'superseded'`), and Decisions Inbox tab.
  2. **`intelligence.action_items`**: Action item + explicit owner extractor and **"Assigned to Me"** Inbox tab with Resolve/Dismiss controls.
  3. **`intelligence.risks`**: Risk & blocker extractor and Risks Inbox tab.
  4. **`intelligence.open_questions`**: Unresolved question extractor and Open Questions Inbox tab.
  5. **`intelligence.timelines`**: Owns `topics` and `topic_links` tables, topic clustering worker, and contributes the **Timelines** top-level navigation view showing chronological project histories.

### 6.6 Main Feature: `workspace_ux` (Onboarding, Storage & Privacy)

* **Manager (`features/workspace_ux/module.rs`):** Coordinates first-run setup and local data governance features.
* **Subfeatures:**
  1. **`workspace_ux.onboarding`**: Contributes the 3-step `AdwNavigationView` setup assistant (dynamically embeds configuration widgets provided by whichever `llm_providers` and `collection` subfeatures are present).
  2. **`workspace_ux.storage_privacy`**: Contributes Preferences Tab 4 (`Storage & Privacy`), showing live disk usage bars (`memory.db`, `vectors.usearch`, `models/`), XDG background sync portal switch (`ashpd`), **"Rebuild Search Index"**, **"Export Encrypted Backup"**, and double-confirmed **"Delete All Local Data"**.

---

## 7. Recursive Removal & Graceful Degradation Verification Matrix

Every module removal below **must** compile cleanly (`cargo build && cargo test`) with **zero manual edits** to `main.rs`, `core/`, parent managers, or unrelated features:

| Deleted Folder | Level | Expected Build & Runtime Result |
| :--- | :--- | :--- |
| `features/llm_providers/subfeatures/unsloth_studio/` | Leaf Subfeature | Compiles cleanly. `Unsloth Studio` disappears from the AI Server preset dropdown; Ollama, LM Studio, and Custom Server continue operating normally. |
| `features/collection/subfeatures/desktop_cache/` | Leaf Subfeature | Compiles cleanly. "Import Local Slack Cache" disappears from Onboarding & Sync Settings; CDP Auth, Backfill, and WebSocket sync work normally. |
| `features/search/subfeatures/reranker/` | Leaf Subfeature | Compiles cleanly. `SearchManager` skips Stage C reranking and returns chronologically sorted RRF Top-$K$ chunks directly. |
| `features/search/subfeatures/semantic_vector/` | Leaf Subfeature | Compiles cleanly. `SearchManager` operates in pure SQLite FTS5 BM25 lexical mode with zero `fastembed`/`usearch` runtime overhead. |
| `features/intelligence/subfeatures/timelines/` | Leaf Subfeature | Compiles cleanly. "Timelines" disappears from the left sidebar; Decisions, Action Items, Risks, and Open Questions Inbox continue operating normally. |
| `features/intelligence/subfeatures/risks/` | Leaf Subfeature | Compiles cleanly. Risks extraction stops and the Risks tab disappears from Knowledge Inbox; all other extractors continue unaffected. |
| `features/intelligence/` | Entire Main Feature | Compiles cleanly. Knowledge Inbox, Timelines, Preferences Tab 3, and background idle extraction vanish cleanly; Collection, Search, LLM Providers, and Ask Q&A operate at 100%. |
| `features/assistant/` | Entire Main Feature | Compiles cleanly. Ask view vanishes cleanly; SlackMem operates as a fast local Slack archive, hybrid search engine, and automated Knowledge Inbox. |
| `features/collection/` *(with `search` kept)* | Entire Main Feature | Compiles cleanly if `search` declares `collection` as `optional` (reads existing `memory.db` in offline archive mode; Sync Preferences tab disappears). |
| `features/llm_providers/` *(with `assistant` enabled)* | Mandatory Dependency Violation | **`build.rs` intentionally fails compilation** with a clear error: `Module 'assistant' declares mandatory dependency 'llm_providers' which is missing or disabled.` Removing/disabling `assistant` and `intelligence` resolves the build immediately. |

---

## 8. Packaging & Automated Architecture Verification Matrix

### 8.1 Native Linux Distribution Targets

* **Debian / Ubuntu (`.deb`):** `cargo-deb` declaring `libgtk-4-1`, `libadwaita-1-0`, `libsecret-1-0`. Installs `/usr/bin/slackmem` and `/usr/share/applications/io.slackmem.SlackMem.desktop`.
* **Fedora / RHEL (`.rpm`):** `cargo-generate-rpm` declaring `gtk4`, `libadwaita`, `libsecret`.
* **Arch Linux (`PKGBUILD`):** Native AUR source build with `gtk4`, `libadwaita`, `libsecret`.
* **Universal Linux (`AppImage`):** Bundled via `linuxdeploy` + GTK4 plugin for glibc 2.38+ distributions.

### 8.2 CI Verification & Recursive Independence Test Suite

| Test Suite | Automated Verification Criteria |
| :--- | :--- |
| **Per-Module Isolated Unit Suites** | Every module's `tests/` directory runs independently with mock `EventBus`/`CommandBus` handles (zero cross-module concrete imports). |
| **Recursive Removal CI Matrix** | Automated CI script clones the workspace, deletes representative leaf folders (`unsloth_studio`, `reranker`, `timelines`, `desktop_cache`) and top-level folders (`intelligence`, `assistant`), and asserts `cargo test` passes with zero code edits. |
| **Mandatory Dependency Guard Test** | CI deletes `llm_providers` while `assistant` is active and asserts `build.rs` fails with the exact expected dependency diagnostic. |
| **Provider Protocol Harness** | Verifies Ollama native `/api/chat` `num_ctx` preservation, LM Studio `/api/v1/models` auth handling, Unsloth Studio `"enable_tools": false` enforcement, and JSON fallback recovery. |
| **1M-Message Scale Benchmark** | 1M synthetic Slack messages (~250K chunks): hybrid search $< 60\text{ ms}$, rerank $< 350\text{ ms}$, idle RAM $< 120\text{ MB}$, SQLCipher + USearch crash recovery with 0 lost messages. |
| **Linux Desktop Smoke Test** | Clean Wayland & X11 rendering, `oo7` Secret Service persistence, and dynamic UI slot composition verified on Ubuntu 24.04/26.04 (GNOME), Fedora 42+ (KDE Plasma), and Arch Linux (Hyprland). |