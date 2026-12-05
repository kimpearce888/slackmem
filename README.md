# SlackMem

**Local-first, API-less AI Slack memory & knowledge platform for Linux.**

SlackMem is a 100% local, privacy-preserving native Linux desktop application that captures, reconstructs, indexes, and analyzes your Slack history without Slack API tokens, Slack App installations, OAuth scopes, workspace-admin approval, or any cloud infrastructure. It connects to your own local LLM server (LM Studio, Ollama, Unsloth Studio, or any OpenAI-compatible endpoint) and turns years of chaotic Slack messages into an instantaneously searchable, citation-backed personal knowledge base.

| Field | Value |
| :--- | :--- |
| Product | SlackMem |
| Platform | Linux x86_64 releases (Wayland & X11); aarch64 supported for source builds |
| Language / GUI | Rust (Edition 2024) · Relm4 0.11 / GTK4 / Libadwaita |
| Storage | SQLite + AES-256 SQLCipher (single encrypted file) |
| Search | SQLite FTS5 (BM25) + USearch HNSW (in-process Qwen3 embeddings) |
| Secrets | Linux Secret Service via `oo7` (GNOME Keyring / KDE KWallet) |
| License | MIT |

## Core capabilities

- **Grounded Q&A** — streaming answers with verified, clickable `[Mx]` citations that open the exact reconstructed Slack thread.
- **Decision & commitment tracking** — Decisions, Action Items, Risks, and Open Questions surfaced autonomously once discussions settle.
- **Chronological topic timelines** — date-ordered project histories tracking superseded decisions.
- **Sub-200 ms hybrid search** — lexical (error codes, ticket IDs) + semantic thread retrieval across 100K–10M+ messages.
- **Zero-friction GUI configuration** — native plain-English dialogs; never hand-edit config files.

## Repository layout & engineering law

This repository is built autonomously by an agent loop defined in [`AGENTS.md`](AGENTS.md), following the authoritative specifications:

- [`docs/slackmem_prd.md`](docs/slackmem_prd.md) — Product Requirements Document (v1.0)
- [`docs/slackmem_psd.md`](docs/slackmem_psd.md) — Engineering Specification (v2.0, Recursive Hierarchical Feature Independence)

Every feature lives in its own recursive vertical slice under `src/features/**` with auto-discovery via `build.rs`; deleting any removable module compiles and passes tests with zero edits elsewhere.

## Build (Linux)

```bash
./scripts/init.sh          # environment preflight (rustc, GTK4 >= 4.12, libadwaita >= 1.5, ...)
cargo build --release
```

Required system packages (Debian/Ubuntu): `build-essential pkg-config cmake perl jq libgtk-4-dev libadwaita-1-dev`.

## Verification gates

```bash
./scripts/verify.sh            # policy checks + fmt + clippy -D warnings + full test suite
./scripts/verify_removal.sh    # recursive module-removal independence proof
```

## Build status

Task-by-task progress is tracked in [`tasks.json`](tasks.json) and [`PROGRESS.md`](PROGRESS.md). Current phase: **Phase 1 — Core Foundation, Recursive Registry, GUI Shell & AI Providers**.
