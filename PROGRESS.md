# SlackMem Build Progress Log

## Repository Baseline
- **Current Phase:** Phase 1 — Core Foundation, Recursive Registry, GUI Shell & AI Providers
- **Next Task:** `P1-03` (see `tasks.json`)
- **Specifications:** `docs/slackmem_prd.md`, `docs/slackmem_psd.md` (v2.0 Recursive Hierarchical Feature Independence)
- **Verification Gates:** `./scripts/init.sh`, `./scripts/verify.sh`, `./scripts/verify_removal.sh`

## Session Handoff Protocol
At the end of every completed task, append a new row below with:
- Date (UTC)
- Task ID
- Commit SHA
- Verification status (`verify.sh` & `verify_removal.sh`)
- Concise notes (key decisions, edge cases handled, next blocker if any)

## Session Log
| Date (UTC) | Task ID | Commit | Checks | Notes |
| :--- | :--- | :--- | :--- | :--- |
| 2026-11-30 | baseline | `c6bbb44` | — | Starter kit applied at project level; `docs/slackmem_prd.md` + `docs/slackmem_psd.md` placed. |
| 2026-11-30 | `P1-01` | `23f883d` | `verify.sh` PASS (policy + fmt + clippy `-D warnings` + tests, 17/17); `verify_removal.sh` SKIP (no `src/features` yet); binary smoke exit 0 | PSD-locked Cargo.toml resolved (456 pkgs; `Cargo.lock` committed). Three documented upstream deviations vs PSD 5.1: `gtk4 0.11`/`libadwaita 0.9` (only pair compatible with locked `relm4 0.11.0`), `chromiumoxide` features `bytes,rustls,zip8` (no `tokio-runtime` feature in 0.9.1; `rustls` alone breaks un-gated fetcher zip code), `fastembed` features `hf-hub,fancy-regex` (`qwen3-text` does not exist in 7.8.0 — Qwen3 models are runtime-selected; tokenizers needs a regex backend). Added `getrandom 0.3` for the CSPRNG 32-byte `db_master_key` (PSD 5.3). Secrets via `oo7 0.4.3` `Keyring` facade with `application=io.slackmem.SlackMem` + schema `key` attributes; `SecretValue` zeroizes on drop and redacts Debug/Display. Headless/CI degraded mode falls back to the in-memory store with a loud warning (keyring absence does not block bootstrap). Sandbox builds use a no-sudo GTK 4.18.6 / libadwaita 1.7.6 sysroot (dpkg extraction + `PKG_CONFIG_SYSROOT_DIR`). Toolchain pinned to 1.100.1. Next: `P1-02` module registry + build.rs scanner. |
| 2026-12-01 | `P1-02` | _this commit_ | `cargo test module_registry` 10/10; `verify.sh` PASS (policy + fmt + clippy `-D warnings`, 33/33 tests); `verify_removal.sh` SKIP on empty tree — removal invariant PROVEN end-to-end with a temporary 2-module probe tree (2/2 removal PASS, then probe deleted); mandatory-dep guard verified to abort with the exact PSD §7 diagnostic; optional-dep emits graceful `cargo:warning` | `build.rs` full pipeline: recursive walk → manifest serde parse → identity/parent/dep/cycle validation (`SLACKMEM_DISABLE_MODULES` honored) → Kahn topo order → `generated_registry.rs` emitting nested `#[path]` module tree (absolute paths — nested `#[path]` inside `include!` resolves against `OUT_DIR`, not `src/`), `MANIFEST_<SCREAMING>` const statics, and `build_module_tree()` attaching children before roots. `core/module_registry`: `FeatureModule`/`FeatureManager` (PSD 4.1 signatures + additive `children_mut`/`as_manager_ref` for mutable traversal), `ManagerCore` delegate plumbing, `ModuleContext`, `ModuleRegistry` lifecycle with runtime toggles persisted to `config.toml`. `core/communication`: typed `EventBus` (tokio broadcast) with the PSD 4.2 event envelope (`CollectionEvent`/`SearchEvent`/`LlmEvent`/`SystemEvent`). `core/application/ui_slots`: PSD 4.3 slot ledger (P1-03 upgrades to live Relm4 components). `main.rs` now `include!`s the generated registry and drives init/start/stop. Next: `P1-03` Relm4 GUI shell. |
