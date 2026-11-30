# SlackMem Autonomous Agent Contract

You are autonomously building **SlackMem**, a Linux-only native desktop Slack Memory & AI Knowledge application written in Rust (`Relm4 0.11.0` / GTK4 / Libadwaita).

## 1. Authoritative Specifications (Do Not Guess)
- `docs/slackmem_prd.md` — Product requirements, user flows, security guarantees, acceptance criteria.
- `docs/slackmem_psd.md` — Engineering architecture (v2.0 Recursive Hierarchical Feature Independence), crate versions, DDL schemas, wire protocols, UI component tree.
- Always read the relevant section of `docs/slackmem_psd.md` before writing code for a task.

## 2. Mandatory Architectural Law: Recursive Hierarchical Feature Independence
Every main feature (`src/features/<feature>/`) and subfeature (`.../subfeatures/<subfeature>/`) MUST follow this exact recursive contract:
- Owns its complete vertical slice: `feature.toml`, `module.rs`, and as applicable `frontend/`, `backend/`, `services/`, `assets/`, `tests/`.
- Parent modules act strictly as **managers and integration points**. Never place a child subfeature's internal implementation inside its parent.
- **Zero Cross-Module Internal Imports:** Never import from another feature or sibling subfeature's internal modules. Communicate exclusively via traits/events in `src/core/` or the narrowest common parent's `shared/` directory.
- **Auto-Discovery Only:** `build.rs` recursively scans `src/features/**/feature.toml` and generates `OUT_DIR/generated_registry.rs`. Never manually hardcode feature registrations in `src/main.rs` or parent managers.
- **Recursive Removal Invariant:** Deleting any non-mandatory feature or subfeature folder MUST compile and pass tests without editing any unrelated file.

## 3. Hard Technical Rules (`ALWAYS` / `NEVER`)
- **ALWAYS** use Ollama's native `POST /api/chat` with explicit `options.num_ctx` and native `format`. **NEVER** call Ollama's `/v1/chat/completions` (it silently truncates context to 4K tokens).
- **ALWAYS** hardcode `"enable_tools": false` on every Unsloth Studio API request to block host Python/bash/web_search execution from untrusted Slack content.
- **ALWAYS** keep embeddings (`Qwen3-Embedding-0.6B`, 512-dim MRL) and reranking (`Qwen3-Reranker-0.6B`) strictly in-process via `fastembed` (`7.8.0`, `qwen3-text`) paired with memory-mapped `usearch` (`f16`). **NEVER** route embeddings or reranking to external LLM servers.
- **ALWAYS** store Slack `xoxc-` tokens, `xoxd-` cookies, Unsloth/LM Studio API keys, and the 32-byte SQLCipher master key exclusively in the Linux Secret Service via `oo7`. **NEVER** write secrets to `config.toml`, stdout, or logs.
- **ALWAYS** delimit untrusted Slack message text inside `<slack_transcript>` XML tags and deterministically validate every `[Mx]` citation ID in Rust before rendering.
- **NEVER** replace GTK4/Libadwaita (`relm4`) with Tauri, Electron, or WebKitGTK; **NEVER** replace `usearch` with `sqlite-vec`; **NEVER** introduce Flatpak sandboxing or cloud AI dependencies.

## 4. Autonomous Session Loop
Execute one atomic task per iteration in strict order:
1. Run `./scripts/init.sh` if this is a fresh environment.
2. Read `PROGRESS.md` and `git log -n 10 --oneline`.
3. Open `tasks.json` and pick the **first** task with `"passes": false` whose `depends_on` tasks all have `"passes": true`.
4. Implement ONLY that task, including unit and offline integration tests using `fixtures/`.
5. Run the task's `verification` command AND `./scripts/verify.sh`.
6. Whenever you add, move, or modify `build.rs`, `src/core/module_registry/`, or any `src/features/` module, also run `./scripts/verify_removal.sh`.
7. Mark `"passes": true` in `tasks.json` ONLY after every verification command exits `0`. Never weaken or skip tests to pass.
8. Append a concise summary to `PROGRESS.md` and create an atomic git commit: `feat(<module>): <task-id> <short summary>`.

## 5. Toolchain Locking Rule
After `P1-01` succeeds and generates `Cargo.lock`, pin the exact installed `rustc` version inside `rust-toolchain.toml` so future sessions remain deterministic. Commit `Cargo.lock` (binary application).
