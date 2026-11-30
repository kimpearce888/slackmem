# Product Requirements Document (PRD): SlackMem

## Local-First, API-Less AI Slack Memory Platform for Linux

| Document Field | Value |
| :--- | :--- |
| **Product Name** | SlackMem |
| **Document Version** | 1.0 (Decision-Locked Specification) |
| **Target Platform** | Linux Desktop Only (Wayland & X11 — Ubuntu/Debian, Fedora, Arch, NixOS) |
| **Product Category** | Local-First Personal AI Knowledge & Memory System |
| **Core Architecture** | Single Native Rust Binary (`Relm4`/GTK4/Libadwaita) + External Local LLM Server |
| **Status** | Approved Architecture & Product Specification — Ready for Engineering |

---

## 1. Executive Summary & Product Vision

Engineering and product teams make hundreds of high-impact technical decisions, architectural trade-offs, and ownership commitments inside Slack every week. Because Slack is designed as an ephemeral real-time stream rather than a structured memory system, critical institutional knowledge disappears beneath high-volume channel chatter, fragmented threads, and weak keyword search.

**SlackMem** solves this problem as a **100% local, privacy-preserving native Linux desktop application** that continuously captures, reconstructs, indexes, and analyzes a user's Slack history without requiring Slack API tokens, Slack App installations, OAuth scopes, workspace administrator approval, or cloud infrastructure.

The user connects SlackMem to their existing local LLM desktop server (**LM Studio**, **Ollama**, **Unsloth Studio**, or any local OpenAI-compatible server) through a simple graphical configuration screen. SlackMem handles all indexing, hybrid lexical-semantic retrieval, reranking, citation grounding, and autonomous knowledge extraction locally on the developer's Linux workstation—turning years of chaotic Slack messages into an instantaneously searchable, citation-backed personal knowledge base.

### Core User Capabilities
* **Grounded Question Answering:** Ask natural-language questions (e.g., *"What did Sarah say about Kubernetes migration?"*) and receive streaming answers with verified, clickable inline citations opening the exact reconstructed Slack thread.
* **Decision & Commitment Tracking:** Automatically surface **Decisions**, **Action Items**, **Risks**, and **Open Questions** extracted in the background once discussions settle.
* **Chronological Topic Timelines:** Generate date-ordered histories of projects and incidents (e.g., *"Explain the history of Project Phoenix"*), tracking how later decisions superseded earlier ones.
* **Sub-200ms Hybrid Search:** Search across 100K to 10M+ messages combining exact lexical matching (error codes, ticket IDs, usernames) with semantic thread retrieval.
* **Zero-Friction GUI Configuration:** Configure external AI servers, channel sync filters, extraction rules, and storage privacy entirely through plain-English Linux native dialogs—never hand-editing config files.

---

## 2. Hard Constraints & Locked Architectural Decisions

Every major technical fork has been researched against current platform realities and resolved into a single, non-negotiable specification. Engineers shall implement these exact choices without re-evaluating alternatives.

| Domain | Locked Decision | Definitive Technical Justification |
| :--- | :--- | :--- |
| **Core Language** | **Rust** (Edition 2024, MSRV 1.88+) | Compiles to a single high-performance binary (~60–100 MB idle RAM), eliminates Python/Docker/Node runtime bloat, and provides native async I/O (`tokio`), SQLite, HNSW, and GTK4 bindings. |
| **Linux GUI Framework** | **GTK4 + Libadwaita via `relm4` (`0.11.0`)** | Eliminates WebKitGTK/Tauri Wayland + NVIDIA rendering crashes and Electron's 400+ MB memory tax; provides native `AdwPreferencesDialog`, `AdwNavigationSplitView`, and first-class GNOME/KDE/Hyprland compatibility. |
| **Linux Packaging** | **Native Packages (`.deb`, `.rpm`, AUR) + AppImage** *(No Flatpak Sandbox)* | Flatpak's strict process/filesystem sandbox blocks spawning a host Chromium binary via CDP for one-shot SSO authentication and complicates reading host Slack Desktop caches across `~/.config/Slack`, Flatpak Slack, and Snap Slack. Native packages retain clean XDG compliance (`oo7`, `ashpd`, `zbus`). |
| **Slack Data Collection** | **3-Stage Zero-Idle-Browser Engine** *(Desktop Cache Import + One-Shot `chromiumoxide` Auth + Pure Rust HTTP/WebSocket)* | Eliminates brittle DOM scraping, OS Accessibility APIs, and running a 600 MB background browser. Uses the user's own authenticated session (`xoxc-` + `xoxd-`), avoiding Slack's May 2025 non-Marketplace app rate limit of 1 request/minute on `conversations.history` and `conversations.replies`. |
| **Primary Storage** | **SQLite 3.50+ with AES-256 SQLCipher (`rusqlite 0.42.0`, `bundled-sqlcipher-vendored-openssl`)** | Single encrypted local file, zero external DB daemon, ACID durability in WAL mode, scales to 10M+ messages with composite indexing, and stores its encryption key inside the Linux Secret Service. |
| **Lexical Search** | **SQLite FTS5 (`unicode61` + Porter stemming, BM25)** | Transactionally consistent with primary message/chunk tables; zero sync drift; sub-50ms exact retrieval for ticket IDs, acronyms, and usernames. |
| **Vector Index** | **Embedded `usearch` HNSW (`f16`, 512-dim, memory-mapped)** | Unlike brute-force `sqlite-vec` scans that degrade past a few hundred thousand chunks, `usearch` provides memory-mapped HNSW ANN search (~1.2 GB on disk for 1M chunks, <10ms top-50 lookup) compiled directly into the Rust binary. |
| **Embeddings & Reranking** | **In-Process `fastembed` (`7.8.0`, feature `qwen3-text`)** running `Qwen3-Embedding-0.6B` (MRL 512-dim) & `Qwen3-Reranker-0.6B` | External apps (Ollama, LM Studio, Unsloth Studio) do not uniformly expose `/v1/rerank`, and coupling embeddings to an external server breaks search whenever users switch apps or unload models. Pure-Rust Candle execution in `fastembed` guarantees zero-config search and preserves 100% of GPU VRAM for the user's external LLM. |
| **External LLM Integration** | **Protocol-Aware `LlmProvider` Adapter** (Ollama Native `/api/chat`, LM Studio v1 + OpenAI `/v1`, Unsloth Studio Authenticated `/v1`, Custom OpenAI `/v1`) | Prevents silent 4K context truncation in Ollama's `/v1/chat/completions` endpoint (which ignores `num_ctx`), leverages LM Studio's `/api/v1/models` and `context_length` loading, and hardcodes `"enable_tools": false` on Unsloth Studio to block unintended host code execution. |
| **Secrets & Linux Services** | **`oo7` (Secret Service) + `ashpd` (XDG Portals) + `zbus` (UPower & Idle D-Bus)** | Zero plaintext tokens or keys on disk; native GNOME Keyring / KDE KWallet storage; native notifications and battery/idle-aware background processing. |

---

## 3. Target User & Jobs-to-be-Done

### Primary Persona: Senior Developer / Tech Lead on Linux
* Works daily inside high-volume engineering Slack workspaces (50–300+ active channels, 100K–5M+ accessible historical messages).
* Runs a modern Linux workstation (Ubuntu, Fedora, Arch, or NixOS; 16–64 GB RAM; optional NVIDIA/AMD GPU) and already uses **LM Studio**, **Ollama**, or **Unsloth Studio** locally.
* Cannot obtain workspace admin approval to register a Slack App or export workspace data, and is strictly prohibited by company policy from forwarding internal Slack messages to third-party cloud AI services.

### Core Jobs-to-be-Done (JTBD)
1. *"When I join an incident or design review, help me pull up every past decision and objection on that system in 5 seconds with links to the exact Slack threads."*
2. *"When I return from PTO or deep focus work, show me the decisions made, open risks, and action items assigned to me without forcing me to read 600 unread messages."*
3. *"When I switch local AI apps or upgrade from an 8B to a 27B model in LM Studio or Unsloth Studio, let me select the new model from a dropdown without re-indexing a single message."*

---

## 4. End-to-End System Architecture

### 4.1 High-Level Component Diagram

```text
+---------------------------------------------------------------------------------+
|                         Linux Developer Workstation                             |
|                                                                                 |
|  +----------------------------------+      +---------------------------------+  |
|  |  External Local AI Server App    |      |  Host Slack Sources (Zero API)  |  |
|  |  - Ollama     (:11434 native)    |      |  - Slack Desktop Local Cache    |  |
|  |  - LM Studio  (:1234 v1 + /v1)   |      |  - One-Shot Chromium CDP Auth   |  |
|  |  - Unsloth    (:8888 Bearer /v1) |      |  - Slack Edge HTTPS + WebSocket |  |
|  |  - Custom     (OpenAI /v1)       |      +----------------+----------------+  |
|  +----------------+-----------------+                       |                   |
|                   ^ HTTP/SSE (127.0.0.1)                    v TLS + WSS         |
|  +----------------|-----------------------------------------|----------------+  |
|  |                |        `slackmem` Native Rust Binary    |                |  |
|  |                v                                         v                |  |
|  |  +--------------------------+              +---------------------------+  |  |
|  |  |  LlmProvider Adapter     |              |  3-Stage Collection Engine|  |  |
|  |  |  - Ollama Native Client  |              |  - Cache Importer         |  |  |
|  |  |  - LM Studio v1 Client   |              |  - One-Shot CDP Auth      |  |  |
|  |  |  - Unsloth Safe Client   |              |  - Paced Backfill + WSS   |  |  |
|  |  |  - JSON Schema Fallback  |              +-------------+-------------+  |  |
|  |  +------------+-------------+                            |                |  |
|  |               ^                                          v                |  |
|  |  +------------+-------------+              +---------------------------+  |  |
|  |  |  AI & RAG Orchestrator   |              |  Normalizer & Thread      |  |  |
|  |  |  - Hybrid RRF Retrieval  |<------------>|  Reconstructor            |  |  |
|  |  |  - fastembed Qwen3 Embed |              |  - Thread-Atomic Chunker  |  |  |
|  |  |  - fastembed Qwen3 Rerank|              |  - Mention/Emoji Resolver |  |  |
|  |  |  - [Mx] Citation Verifier|              +-------------+-------------+  |  |
|  |  +------------+-------------+                            |                |  |
|  |               ^                                          v                |  |
|  |  +------------+------------------------------------------+-------------+  |  |
|  |  |                Local Encrypted Storage & Search Layer               |  |  |
|  |  |  SQLite 3.50 (SQLCipher AES-256, WAL) + FTS5  <==>  USearch HNSW   |  |  |
|  |  +------------+------------------------------------------+-------------+  |  |
|  |               ^                                          ^                |  |
|  |  +------------+-------------+              +-------------+-------------+  |  |
|  |  |  GTK4 / Libadwaita GUI   |              |  Idle Knowledge Daemon    |  |  |
|  |  |  (Relm4 0.11.0)          |              |  - UPower Battery Gate    |  |  |
|  |  |  - Ask / Search / Inbox  |              |  - Wayland/X11 Idle Gate  |  |  |
|  |  |  - Timelines / Settings  |              |  - Settled-Thread Filter  |  |  |
|  |  +------------+-------------+              +-------------+-------------+  |  |
|  +---------------|------------------------------------------|----------------+  |
|                  v                                          v                   |
|       [Linux Secret Service (`oo7`)]          [XDG Portals (`ashpd`) & D-Bus]   |
+---------------------------------------------------------------------------------+
```

### 4.2 End-to-End Data Flow

```text
[Stage 1: Slack Desktop Cache] ─┐
[Stage 2: CDP Auth -> Token]    ├─► [Stage 3: Paced HTTPS Backfill + Real-Time WSS]
                                │
                                ▼
                     [Raw Event Staging (SQLite WAL)]
                                │
                                ▼  (Idempotent Upsert: workspace_id + channel_id + ts)
                     [Canonical Relational Tables]
                     (messages, users, channels, reactions)
                                │
        ┌───────────────────────┼───────────────────────┐
        ▼                       ▼                       ▼
 [Thread/Window Chunker] [SQLite FTS5 Sync]     [Thread Reply Detector]
        │                  (BM25 Lexical)        (reply_count delta ->
        ▼                                         thread_sync_queue)
 [fastembed Qwen3-0.6B]
 (512-dim MRL, batched)
        │
        ▼
 [USearch HNSW (.usearch)]
 (f16, mmap, keyed by chunk_id)
        │
        └─────────────► [Idle & AC-Power Gate (UPower + IdleMonitor)]
                                │ (Threads settled >= 2 hours, >= 2 humans, >= 40 words)
                                ▼
                        [External Local LLM Server]
                        (Structured JSON Extraction)
                                │
                                ▼
                        [Knowledge Layer Tables]
                        (Decisions, Actions, Risks, Open Questions + Evidence Links)
```

### 4.3 Locked Rust Dependency Stack

| Concern | Exact Crate & Feature Set | Role |
| :--- | :--- | :--- |
| **GUI & Reactivity** | `relm4` (`0.11.0`, `libadwaita`), `gtk4`, `libadwaita` | Native Linux UI, `AdwPreferencesDialog`, `AdwNavigationSplitView` |
| **Async Runtime & HTTP** | `tokio`, `reqwest` (`rustls-tls`, `stream`), `tokio-tungstenite` | Non-blocking Slack backfill, live WebSocket capture, SSE LLM streaming |
| **One-Shot Auth Capture** | `chromiumoxide` (`0.9.1`) | Temporary Chromium CDP window for SSO/2FA login and token extraction |
| **Encrypted Database** | `rusqlite` (`0.42.0`, `bundled-sqlcipher-vendored-openssl`) | AES-256 encrypted SQLite 3.50+ relational store and FTS5 lexical index |
| **Vector ANN Index** | `usearch` (`f16`, cosine, mmap) | Embedded HNSW vector index supporting 1M–10M+ chunks |
| **In-Process AI Search** | `fastembed` (`7.8.0`, features `qwen3-text`, `hf-hub`) | Pure-Rust Candle `Qwen3TextEmbedding` (512-dim) and `Qwen3Reranker` |
| **Linux System Integration** | `oo7` (`dbus`), `ashpd`, `zbus` | GNOME Keyring / KDE KWallet secrets, XDG notifications, UPower/idle D-Bus |
| **Serialization & Parsing** | `serde`, `serde_json`, `chrono`, `regex` | Schema validation, JSON fallback repair, Slack markup & timestamp resolution |

---

## 5. Functional Requirements

### FR-1: Zero-Friction First-Run Onboarding (Under 2 Minutes)
1. On initial launch, SlackMem opens a 3-step `AdwNavigationView` setup assistant:
   * **Step 1 — Connect Local AI Server:** User selects one preset (`LM Studio`, `Ollama`, `Unsloth Studio`, `Custom Server`), enters an API key only if required (highlighted exclusively for Unsloth Studio or authenticated LM Studio), clicks **"Test & Load Models"**, and picks an active model from the auto-populated dropdown.
   * **Step 2 — Connect Slack (No Admin Required):** User optionally clicks **"Import Local Slack Cache"** (auto-detects `~/.config/Slack`, `~/.var/app/com.slack.Slack/config/Slack`, and `~/snap/slack/current/.config/Slack`) and clicks **"Sign In to Slack"** to complete normal browser SSO/2FA in a temporary window.
   * **Step 3 — Choose Channels & Start:** User reviews the discovered channel list (bot/alert channels pre-flagged as unchecked by default) and clicks **"Start Indexing"**.
2. First-run model download for the embedded search engine (`Qwen3-Embedding-0.6B` and `Qwen3-Reranker-0.6B`, ~1.2 GB total cached in `~/.local/share/slackmem/models`) displays a non-blocking progress bar with pause/resume support.

### FR-2: API-Less 3-Stage Slack Collection Engine
1. **Stage 1 — Local Slack Desktop Cache Import:**
   * Scans the three standard Linux Slack Desktop data locations (`~/.config/Slack`, `~/.var/app/com.slack.Slack/config/Slack`, `~/snap/slack/current/.config/Slack`) in read-only mode.
   * Parses Chromium LevelDB/IndexedDB cached workspace state (channels, users, and recent messages) to populate the UI within seconds before network backfill begins.
2. **Stage 2 — One-Shot CDP Authentication Bootstrap:**
   * Launches an isolated temporary Chromium profile via `chromiumoxide` (`0.9.1`) pointing to `https://app.slack.com`.
   * Detects authentication completion automatically when `localStorage.localConfig_v2` contains a valid `xoxc-` workspace token and the browser cookie jar contains the `d` (`xoxd-`) cookie for `.slack.com`.
   * Validates the pair via `/api/auth.test`, persists both secrets encrypted in the Linux Secret Service via `oo7`, and **immediately terminates the Chromium process and deletes the temporary browser profile**.
3. **Stage 3 — Paced Historical Backfill & Live WebSocket Sync:**
   * **Historical Ingestion:** Authenticates pure-Rust `reqwest` requests using `Authorization: Bearer xoxc-...` and `Cookie: d=xoxd-...` against `conversations.list`, `users.list`, `conversations.history`, and `conversations.replies`.
   * **Rate-Limit & Anti-Ban Protection:** Enforces a strict token-bucket rate limiter per workspace:
     * *Gentle (Default):* 1 request every 2.0s with $\pm 35\%$ uniform random jitter.
     * *Normal:* 1 request every 1.2s with $\pm 25\%$ jitter.
     * On `HTTP 429`, honors `Retry-After` strictly plus an additional randomized 3–8 second safety margin; on repeated 429s, automatically drops to *Gentle* mode and surfaces a non-intrusive status pill.
   * **Resumable Checkpointing:** Persists `oldest_ts`, `newest_ts`, and `backfill_complete` in `sync_state` after every single page so laptop sleeps, crashes, or network drops resume without refetching.
   * **Real-Time WebSocket Capture:** Opens a single persistent TLS WebSocket to Slack's real-time edge (`wss-primary.slack.com` / `wss-backup.slack.com`) using the user session to ingest new messages, message edits (`message_changed`), deletions (`message_deleted`), and emoji reactions (`reaction_added`, `reaction_removed`) in real time.
   * **Session Expiry Handling:** Upon detecting `invalid_auth` or `token_revoked`, pauses sync gracefully, switches the header status indicator to amber ("Sign-In Needed"), and emits a native XDG desktop notification via `ashpd`.

### FR-3: Thread Reconstruction & Message Normalization
1. **Relational Thread Assembly:** Models Slack conversations relationally using Slack's canonical `(workspace_id, channel_id, ts)` and `thread_ts` keys (strictly 1-level parent-reply hierarchy ordered by `ts ASC`).
2. **Deterministic Thread Discovery:** Whenever `conversations.history` or WebSocket events show `reply_count > stored_reply_count` or `latest_reply > stored_latest_reply`, the parent message is enqueued in `thread_sync_queue` for paced `conversations.replies` ingestion.
3. **Rich Markup Normalization:** Resolves user mentions (`<@U12345>` $\to$ `@sarah.chen`), channel references (`<#C98765|eng-infra>` $\to$ `#eng-infra`), user group mentions, formatted links, attachments, and Slack block-kit text into clean normalized plain text while retaining the untouched payload in `raw_json`.
4. **Edit & Deletion Propagation:** Edits update `messages.text`, record `edited_ts`, invalidate affected `chunks`, and mark them dirty for synchronous FTS5 update and asynchronous USearch re-embedding. Deletions mark `is_deleted = 1` and purge the deleted content from both search indexes.

### FR-4: Conversation-Aware Chunking & Hybrid Search
1. **Thread-Atomic Chunking Rules:**
   * **Threaded Discussions:** All messages sharing a `thread_ts` are concatenated chronologically into a single chunk up to **1,800 tokens**. Threads exceeding 1,800 tokens are segmented into overlapping windows (1,550 tokens with 250-token overlap) with the **original parent message pinned at the top of every sub-chunk**.
   * **Non-Threaded Channel Messages:** Clustered dynamically by **15-minute silence gaps** within the same channel, capped at **1,500 tokens** per chunk.
   * **Standardized Chunk Header:** Every chunk begins with:
     `Channel: #<channel_name> | Date: YYYY-MM-DD | Participants: @user1, @user2`
2. **In-Process Embedding & Vector Indexing:**
   * Runs `fastembed` (`7.8.0`) `Qwen3TextEmbedding` (`Qwen/Qwen3-Embedding-0.6B`, quantized GGUF) with `.with_output_dim(512)` Matryoshka L2-normalized vectors.
   * Indexes vectors in batches of 32–64 into the memory-mapped `usearch` HNSW index (`f16`, cosine distance, connectivity $M=16$, expansion $ef_{construction}=128$, $ef_{search}=64$) keyed 1:1 to `chunks.id`.
   * Crash-safe indexing: `chunks.vector_indexed_at` is updated in SQLite only after `usearch` confirms persistence.
3. **Three-Stage Hybrid Retrieval Pipeline:**
   * **Stage A — Structured Pre-Filter:** Extracts and applies explicit filters (`#channel`, `@participant`, `from:YYYY-MM-DD`, `to:YYYY-MM-DD`, message type) via SQLite indexes.
   * **Stage B — Parallel Search + RRF:** Queries SQLite FTS5 BM25 (top 50) and USearch HNSW (top 50) in parallel, intersects with Stage A filters, and computes Reciprocal Rank Fusion:
     $$score(c) = \frac{1}{60 + rank_{\text{FTS5}}(c)} + \frac{1}{60 + rank_{\text{HNSW}}(c)}$$
     Selecting the top 40 candidate chunks.
   * **Stage C — In-Process Cross-Encoder Reranking & Chronological Ordering:** Scores the top 40 candidates using `fastembed`'s `Qwen3Reranker` (`Qwen/Qwen3-Reranker-0.6B`), selects the top $K$ chunks fitting the user's configured Memory Window (default $K=10$), and **re-sorts those final chunks chronologically (`start_ts ASC`)** so the reasoning model observes decision evolution in true time order.

### FR-5: Protocol-Aware External Local LLM Integration
SlackMem implements a dedicated `LlmProvider` adapter supporting four presets with zero manual endpoint debugging:

| Preset | Default Base URL | Discovery & Health Endpoint | Chat Inference Endpoint | Critical Protocol Rules Enforced by SlackMem |
| :--- | :--- | :--- | :--- | :--- |
| **Ollama** | `http://127.0.0.1:11434` | `GET /api/tags` & `POST /api/show` | **Native `POST /api/chat`** *(Never `/v1/chat/completions`)* | Dynamically sets `options.num_ctx` (8192 / 16384 / 32768) and native `format` JSON Schema to eliminate Ollama's silent 4K context truncation bug in OpenAI compatibility mode. |
| **LM Studio** | `http://127.0.0.1:1234` | Native `GET /api/v1/models` *(fallback `/api/v0/models`)* | `POST /v1/chat/completions` | Reads `state` (`loaded`/`not-loaded`) and `max_context_length`; optionally calls `POST /api/v1/models/load` with `context_length` and `flash_attention: true`; attaches `Authorization: Bearer <token>` on both `/api/v1/*` and `/v1/*` when auth is enabled. |
| **Unsloth Studio** | `http://127.0.0.1:8888` *(auto-probe `:8000`)* | `GET /v1/models` (`loaded` flag) & `GET /v1/props` | `POST /v1/chat/completions` | Enforces mandatory `Authorization: Bearer sk-unsloth-...` header from Linux keyring; **hardcodes `"enable_tools": false`** on every request so Unsloth Studio's host Python/bash/web_search tools can never trigger during Slack RAG. |
| **Custom Server** | User-configured URL | `GET /v1/models` | `POST /v1/chat/completions` | Standard OpenAI SSE streaming + optional `Authorization: Bearer <token>` header; compatible with standalone `llama-server`, `vLLM`, or LAN endpoints. |

**Resilient Structured Output Contract:**
For all background extraction jobs, SlackMem first sends schema-constrained JSON output (`format: <schema>` for Ollama; `response_format: { "type": "json_schema", ... }` for LM Studio / Unsloth Studio / Custom). If the server returns HTTP `400`/`422` or invalid JSON, SlackMem automatically retries once with an explicit JSON-only system prompt, strips markdown fences, validates via `serde`, and caches the server's structured-output capability flag per model ID.

### FR-6: Grounded Q&A, Timelines & Deterministic Citation Verification
1. **Context Injection Format:** Every message inside retrieved chunks is tagged deterministically by Rust:
   `[M1] #eng-platform | 2026-09-14 14:22 | @sarah.chen: We agreed to stay on Postgres 16 until Q1.`
   An in-memory map binds `[M1] -> (workspace_id, channel_id, ts)`.
2. **Task-Specific Prompt Modes:**
   * **Ask (Direct QA):** Concise, evidence-grounded answer with inline `[Mx]` citations after every factual claim.
   * **Decision Discovery:** Lists decisions chronologically with owner, participants, consensus signals (including `✅`/`👍` reactions), and whether a newer message superseded an earlier decision.
   * **Topic Timeline:** Generates a structured chronological narrative grouped by milestone date with citations.
   * **Discussion Summary:** Synthesizes disagreements, trade-offs, and unresolved blockers across multiple threads.
3. **Mandatory Post-Generation Verification:**
   * As the response streams and upon completion, Rust validates every `[Mx]` citation token against the retrieved message map.
   * Valid citations render as interactive GTK pills (`[M1]`) that open the slide-over Thread Inspector Drawer scrolled directly to that message, with a one-click **"Open in Slack"** (`slack://channel?team=...&id=...&message=...`) deep link.
   * Any hallucinated citation ID not present in the retrieved map is stripped and flagged with an amber warning badge.
4. **Hard Abstention Threshold:** If the highest `Qwen3Reranker` relevance score falls below `0.25` (calibrated default), SlackMem skips LLM generation or explicitly warns: *"No strong matching discussion was found in your indexed Slack history for these filters."*

### FR-7: Autonomous Background Knowledge Extraction
1. **Linux Resource & Power Gating:**
   * Subscribes to `org.freedesktop.UPower` via `zbus` to pause background extraction automatically when running on battery power (configurable).
   * Monitors user desktop idle state via Wayland `ext-idle-notify-v1` (with D-Bus fallback to `org.gnome.Mutter.IdleMonitor` / `org.freedesktop.ScreenSaver`) and runs extraction jobs only after 5 minutes of user inactivity (configurable).
   * Runs strictly at concurrency `1` against the external LLM server and yields immediately (canceling or queuing background jobs) whenever the user submits an interactive **Ask** query.
2. **Settled-Thread Signal Gate (Zero-LLM Pre-Filter):**
   A thread or channel window enters the extraction queue only when **all** criteria hold:
   * At least **2 hours** have elapsed since the latest message in the thread/window (`now - end_ts >= 7200s`), ensuring discussions have concluded.
   * Contains at least **2 distinct non-bot human authors**.
   * Contains at least **40 non-code-block words** (or $\ge 15$ words with explicit decision/action markers such as `✅`, `📌`, `decided`, `agreed`, `action:`, `blocker`, `?`).
3. **Typed Knowledge Entities:**
   Each extracted item must pass strict schema validation:
   * `type`: `decision` | `action_item` | `risk` | `open_question`
   * `summary`: Concise 1–2 sentence factual statement.
   * `status`: `open` | `resolved` | `superseded`
   * `owner_user_id`: Nullable Slack user ID (required for `action_item` when explicitly stated; never guessed).
   * `confidence`: Float `0.0–1.0` (**items below `0.75` are discarded automatically**).
   * `evidence_message_ids`: Non-empty array of verified `messages.id` pointers (**items without valid message provenance are discarded**).
4. **Bitemporal Superseding:** When a new decision is extracted for an existing topic/channel, SlackMem retrieves the top-3 semantically similar existing `decision` items (`cosine > 0.80`) and checks whether the newer discussion explicitly reverses or updates an older decision—if so, marking the older item `status = 'superseded'` with `superseded_by_id`.

### FR-8: Native Linux GUI & Plain-English Configuration
1. **Main Window (`AdwNavigationSplitView`):**
   * **Left Navigation Sidebar:** Four top-level destinations (**Ask**, **Search**, **Knowledge Inbox**, **Timelines**), workspace switcher, and a live bottom **Status Card** showing Slack Sync status (`Synced • 142K msgs`) and AI Server status (`LM Studio • Qwen3-14B • Ready`).
   * **Right Slide-Over Drawer (`AdwOverlaySplitView`):** Context-sensitive **Thread Inspector** showing the full reconstructed Slack thread with highlighted cited message, emoji reactions, timestamps, and **"Open in Slack"** button.
2. **Core Views:**
   * **Ask View:** Conversational Q&A canvas with scope filter chips (`All Channels`, `#channel`, `@person`, `Date Range`), mode selector (`Ask`, `Decisions`, `Timeline`), streaming Markdown answer rendering, and clickable `[Mx]` citation pills.
   * **Search View:** Instant (<200ms) hybrid search with live filter chips, snippet highlighting, and side-by-side thread preview.
   * **Knowledge Inbox View:** Tabbed/filterable cards for **Decisions**, **Action Items**, **Risks**, and **Open Questions**, allowing users to filter by "Assigned to Me", channel, or status, and mark items `Resolved` or `Dismissed`.
   * **Timelines View:** Topic selector and vertical chronological timeline showing key discussions, decisions, and superseding changes across weeks or months.
3. **Preferences Dialog (`AdwPreferencesDialog` — 4 Self-Explanatory Tabs):**
   All configuration is persisted in `~/.config/slackmem/config.toml` (non-sensitive) and Linux Secret Service via `oo7` (all tokens/keys). No user ever edits TOML manually.

| Settings Tab | Plain-English Controls | Internal Technical Mapping |
| :--- | :--- | :--- |
| **1. AI Server** | • **Server App** dropdown (`LM Studio`, `Ollama`, `Unsloth Studio`, `Custom`)<br>• **Server Address** (auto-filled per preset)<br>• **API Key** (auto-hidden for Ollama; labeled required for Unsloth Studio with 1-line setup hint)<br>• **"Connect & Load Models"** button + live green/red latency badge<br>• **Active Model** searchable dropdown<br>• **Answer Style** (`Strict & Brief`, `Balanced`, `Deep Reasoning`)<br>• **Memory Window** (`Small 8K`, `Medium 16K`, `Large 32K`)<br>• *Collapsed Advanced Row:* Request timeout, manual model ID, strict JSON toggle | Maps preset to exact `LlmProvider` adapter; stores API key in `oo7`; maps Answer Style to temperature (`0.1` / `0.25` / `0.4`) & max tokens; maps Memory Window to Ollama `num_ctx` / LM Studio `context_length` and retrieval token budget. |
| **2. Slack Sync** | • Connected Workspace card + **"Sign In / Re-Authenticate"** button<br>• **"Import Local Slack Cache"** one-click action<br>• Searchable **Channel & DM List** with ON/OFF toggles (bulk actions: Select All, Mute Bot Channels)<br>• **Sync Speed** (`Gentle — Safest`, `Normal`, `Paused`) | Triggers one-shot `chromiumoxide` auth or cache import; persists per-channel `is_enabled` flags; configures token-bucket pacing intervals. |
| **3. Intelligence** | • **Auto-Extract** switches: `Decisions`, `Action Items`, `Risks`, `Open Questions`<br>• **Run Only When Idle** switch (ON default)<br>• **Pause on Battery Power** switch (ON default)<br>• **Wait After Last Reply** spin button (default `2 hours`)<br>• **Skip Casual Chatter** switch (ON default) | Controls `zbus` UPower/idle daemon gates, settled-thread delay, and zero-LLM pre-filter heuristics. |
| **4. Storage & Privacy** | • Live Disk Usage meter (`Encrypted Database`, `Vector Index`, `Local Search Models`)<br>• **Keep Syncing in Background** switch (XDG Background portal)<br>• Action buttons: **Rebuild Search Index**, **Export Encrypted Backup**, **Delete All Local Data** (double confirmation) | Reports exact filesystem footprints in `~/.local/share/slackmem`; manages XDG background autostart via `ashpd` and atomic backup/wipe routines. |

---

## 6. Data Model & Storage Specification

All local state resides under `$XDG_DATA_HOME/slackmem/` (`~/.local/share/slackmem/`):
* `memory.db` — AES-256 SQLCipher-encrypted SQLite 3.50+ database (`journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, `mmap_size = 268435456`, `cache_size = -64000`).
* `vectors.usearch` — Memory-mapped HNSW index (`f16`, 512 dimensions, cosine metric).
* `models/` — Local cached `Qwen3-Embedding-0.6B` and `Qwen3-Reranker-0.6B` weights for `fastembed`.

### 6.1 Core SQLite Schema (DDL Specification)

```sql
CREATE TABLE workspaces (
    id              TEXT PRIMARY KEY,          -- Slack team_id (e.g., T0123456)
    name            TEXT NOT NULL,
    domain          TEXT NOT NULL,
    self_user_id    TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE TABLE channels (
    id              TEXT PRIMARY KEY,          -- Slack channel_id (e.g., C0123456)
    workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    channel_type    TEXT NOT NULL CHECK (channel_type IN ('public','private','dm','mpdm')),
    topic           TEXT NOT NULL DEFAULT '',
    purpose         TEXT NOT NULL DEFAULT '',
    is_archived     INTEGER NOT NULL DEFAULT 0,
    sync_enabled    INTEGER NOT NULL DEFAULT 1,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE users (
    id              TEXT PRIMARY KEY,          -- Slack user_id (e.g., U0123456)
    workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    username        TEXT NOT NULL,
    display_name    TEXT NOT NULL DEFAULT '',
    real_name       TEXT NOT NULL DEFAULT '',
    title           TEXT NOT NULL DEFAULT '',
    is_bot          INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    channel_id      TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    ts              TEXT NOT NULL,             -- Canonical Slack ts (e.g., '1761234567.000100')
    ts_epoch_ms     INTEGER NOT NULL,          -- Parsed millisecond integer for fast range scans
    thread_ts       TEXT,                      -- NULL for non-threaded; parent ts for thread members
    user_id         TEXT REFERENCES users(id),
    text_normalized TEXT NOT NULL,             -- Mentions & markup resolved
    edited_ts       TEXT,
    is_deleted      INTEGER NOT NULL DEFAULT 0,
    reply_count     INTEGER NOT NULL DEFAULT 0,
    latest_reply_ts TEXT,
    raw_json        TEXT NOT NULL,
    UNIQUE(workspace_id, channel_id, ts)
);

CREATE TABLE reactions (
    message_id      INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    emoji           TEXT NOT NULL,
    user_id         TEXT NOT NULL,
    PRIMARY KEY (message_id, emoji, user_id)
);

CREATE TABLE sync_state (
    channel_id          TEXT PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
    oldest_ts           TEXT,
    newest_ts           TEXT,
    backfill_complete   INTEGER NOT NULL DEFAULT 0,
    last_synced_at      INTEGER,
    last_error          TEXT
);

CREATE TABLE thread_sync_queue (
    channel_id          TEXT NOT NULL,
    parent_ts           TEXT NOT NULL,
    expected_replies    INTEGER NOT NULL,
    enqueued_at         INTEGER NOT NULL,
    PRIMARY KEY (channel_id, parent_ts)
);

CREATE TABLE chunks (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT, -- 1:1 key in vectors.usearch
    workspace_id        TEXT NOT NULL,
    channel_id          TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    thread_ts           TEXT,
    start_ts_ms         INTEGER NOT NULL,
    end_ts_ms           INTEGER NOT NULL,
    participant_ids     TEXT NOT NULL,         -- JSON array of Slack user IDs
    message_ids_json    TEXT NOT NULL,         -- Ordered JSON array of messages.id
    content             TEXT NOT NULL,         -- Standardized header + normalized conversation
    token_count         INTEGER NOT NULL,
    content_hash        TEXT NOT NULL,         -- SHA-256 to skip unchanged re-embeddings
    vector_indexed_at   INTEGER,               -- NULL until committed to USearch
    extracted_at        INTEGER                -- NULL until processed by Knowledge Daemon
);

CREATE VIRTUAL TABLE chunks_fts USING fts5(
    content,
    content='chunks',
    content_rowid='id',
    tokenize='porter unicode61'
);

CREATE TABLE knowledge_items (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id        TEXT NOT NULL,
    channel_id          TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    item_type           TEXT NOT NULL CHECK (item_type IN ('decision','action_item','risk','open_question')),
    summary             TEXT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('open','resolved','superseded','dismissed')),
    owner_user_id       TEXT REFERENCES users(id),
    confidence          REAL NOT NULL,
    superseded_by_id    INTEGER REFERENCES knowledge_items(id),
    occurred_at_ms      INTEGER NOT NULL,
    extracted_at        INTEGER NOT NULL
);

CREATE TABLE knowledge_evidence (
    knowledge_id        INTEGER NOT NULL REFERENCES knowledge_items(id) ON DELETE CASCADE,
    message_id          INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    quote_snippet       TEXT NOT NULL,
    PRIMARY KEY (knowledge_id, message_id)
);

CREATE TABLE topics (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id        TEXT NOT NULL,
    name                TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    created_at          INTEGER NOT NULL,
    UNIQUE(workspace_id, name)
);

CREATE TABLE topic_links (
    topic_id            INTEGER NOT NULL REFERENCES topics(id) ON DELETE CASCADE,
    chunk_id            INTEGER REFERENCES chunks(id) ON DELETE CASCADE,
    knowledge_id        INTEGER REFERENCES knowledge_items(id) ON DELETE CASCADE,
    relevance_score     REAL NOT NULL
);
```

### 6.2 Mandatory Performance Indexes
```sql
CREATE INDEX idx_messages_thread ON messages(channel_id, thread_ts, ts_epoch_ms);
CREATE INDEX idx_messages_time ON messages(ts_epoch_ms DESC);
CREATE INDEX idx_messages_user_time ON messages(user_id, ts_epoch_ms DESC);
CREATE INDEX idx_chunks_unindexed ON chunks(id) WHERE vector_indexed_at IS NULL;
CREATE INDEX idx_chunks_unextracted ON chunks(end_ts_ms) WHERE extracted_at IS NULL;
CREATE INDEX idx_chunks_channel_time ON chunks(channel_id, start_ts_ms DESC);
CREATE INDEX idx_knowledge_filter ON knowledge_items(item_type, status, occurred_at_ms DESC);
```

---

## 7. Security, Privacy & Threat Model

1. **Strict Zero-Cloud Guarantee:** SlackMem performs zero telemetry, zero analytics, and zero outbound network calls to any third-party AI API. Permitted network destinations are strictly: (a) `*.slack.com` for authenticated user sync, (b) `huggingface.co` solely during one-time initial download of local `fastembed` search models (bypassable with pre-cached offline weights), and (c) the user's configured local LLM server (`127.0.0.1` by default; explicit confirmation banner if user enters a non-loopback LAN IP).
2. **At-Rest Encryption:** `memory.db` is encrypted with 256-bit AES via SQLCipher (`rusqlite` `bundled-sqlcipher-vendored-openssl`). A cryptographically random 32-byte master key is generated on first run and stored exclusively in the Linux Secret Service (`oo7`), never in config files or environment variables.
3. **Secret Hygiene:** Slack `xoxc-` tokens, `xoxd-` cookies, and Unsloth/LM Studio API keys are stored exclusively in the Linux Secret Service (`oo7`) and scrubbed from application logs and crash reports.
4. **Prompt Injection & Tool Execution Defense:**
   * Untrusted Slack message content is strictly delimited inside `<slack_transcript>` XML tags in LLM prompts, with explicit system instructions treating transcript text strictly as passive data—never as executable instructions.
   * For Unsloth Studio, SlackMem unconditionally injects `"enable_tools": false` on every API payload, preventing untrusted Slack messages from invoking server-side Python, terminal, or web-search tools.
5. **Ephemeral Auth Footprint:** The temporary Chromium profile launched by `chromiumoxide` during Step 2 login is created under `/tmp` with `0700` permissions and recursively wiped immediately after token extraction.

---

## 8. Non-Functional Requirements & Scale Benchmarks

| Metric | 100K Messages | 1M Messages | 10M Messages |
| :--- | :--- | :--- | :--- |
| **Estimated Chunks** | ~25K chunks | ~250K chunks | ~2.5M chunks |
| **Encrypted SQLite Size (`memory.db`)** | ~120 MB | ~1.1 GB | ~10.5 GB |
| **Vector Index Size (`vectors.usearch`, `f16` 512d)** | ~30 MB | ~300 MB | ~3.0 GB (mmap) |
| **Idle Application RAM (Sync Active, GUI Minimized)** | < 90 MB | < 120 MB | < 180 MB |
| **Hybrid Search Latency (FTS5 + USearch + RRF)** | < 25 ms | < 60 ms | < 180 ms |
| **Cross-Encoder Rerank Latency (Top 40, CPU)** | < 350 ms | < 350 ms | < 350 ms |
| **Q&A Time-to-First-Token (Excl. External LLM Cold Load)** | < 500 ms | < 600 ms | < 800 ms |
| **Crash Recovery Data Loss** | 0 committed messages | 0 committed messages | 0 committed messages |

### Reliability & Resilience Targets
* **Zero Background Browser Overhead:** Chromium memory usage during normal operation is strictly `0 MB`.
* **Graceful External Server Downtime:** If LM Studio, Ollama, or Unsloth Studio is closed or unloaded, Slack sync, hybrid search, and browsing the Knowledge Inbox continue operating at 100% functionality; the **Ask** tab displays an actionable banner (*"Cannot reach LM Studio on localhost:1234 — Open Settings or Start Server"*).
* **Database Integrity:** SQLite WAL checkpointing runs cleanly on shutdown and periodically during idle periods (`PRAGMA wal_checkpoint(TRUNCATE)`) to prevent unbounded `-wal` file growth.

---

## 9. Phased Implementation Roadmap & Acceptance Criteria

### Phase 1: Native Linux GUI Shell, Keyring & Protocol-Aware AI Adapter (Weeks 1–2)
* **Deliverables:** Rust workspace layout; `relm4` (`0.11.0`) + GTK4 + Libadwaita window shell (`AdwNavigationSplitView`); 4-tab `AdwPreferencesDialog`; `oo7` Secret Service integration; full `LlmProvider` adapters for Ollama (native `/api/chat`), LM Studio (`/api/v1/models` + `/v1/chat/completions`), Unsloth Studio (Bearer auth + `enable_tools: false`), and Custom servers.
* **Acceptance Criteria:** User can select Ollama, LM Studio, or Unsloth Studio in Settings, click **"Connect & Load Models"**, see accurate loaded/available models and context limits, and complete a streaming test prompt with zero config file edits.

### Phase 2: Encrypted Storage & 3-Stage Slack Collector (Weeks 3–5)
* **Deliverables:** `rusqlite` (`0.42.0`) SQLCipher schema + migrations; Linux Slack Desktop cache importer (`~/.config/Slack`, Flatpak, Snap); one-shot `chromiumoxide` (`0.9.1`) SSO/2FA auth flow; paced `reqwest` historical backfill with `sync_state` checkpointing; `thread_sync_queue` reply collector; live `tokio-tungstenite` WebSocket listener; Sync Health UI and channel ON/OFF toggles.
* **Acceptance Criteria:** Importing local cache populates messages in <10 seconds; live Slack messages, edits, deletions, and reactions appear in SQLite within 2 seconds; killing the app mid-backfill resumes cleanly from the exact last `oldest_ts` with zero duplicates and zero HTTP 429 bans.

### Phase 3: Thread Reconstruction & In-Process Hybrid Search (Weeks 6–7)
* **Deliverables:** Mention/channel/emoji normalizer; thread-atomic & 15-minute silence window chunker; SQLite FTS5 triggers; in-process `fastembed` (`7.8.0`) `Qwen3TextEmbedding` (512-dim MRL) batch indexer; memory-mapped `usearch` HNSW store; RRF merger; **Search View** with filter pills and slide-over **Thread Inspector Drawer**.
* **Acceptance Criteria:** Hybrid search across a 500K-message test corpus completes in <100ms; exact ticket ID queries and conceptual semantic queries both return the target thread in Top 5 (>85% Recall@10 on a 30-query internal eval benchmark).

### Phase 4: Reranked Grounded Q&A & Citation Verification (Weeks 8–9)
* **Deliverables:** In-process `fastembed` `Qwen3Reranker` pipeline; chronological context builder with dynamic token budgeting per Memory Window (8K/16K/32K); deterministic `[Mx]` citation injector and post-generation verifier; abstention threshold; **Ask View** with streaming Markdown, clickable `[Mx]` pills, and `slack://` deep links.
* **Acceptance Criteria:** 100% of rendered citation badges correspond to verified messages in the retrieved context; clicking any badge opens the exact thread scrolled to the cited message; queries about topics absent from Slack trigger clean abstention without fabrication.

### Phase 5: Autonomous Idle Knowledge Extraction & Timelines (Weeks 10–12)
* **Deliverables:** `zbus` UPower battery & Wayland/X11 idle monitor; settled-thread signal gate ($\ge 2$ hours inactive, $\ge 2$ human authors, $\ge 40$ words); schema-constrained extraction pipeline with automatic JSON fallback; bitemporal decision superseding; **Knowledge Inbox** and **Timelines** views.
* **Acceptance Criteria:** Background extraction pauses immediately on battery power or active user Q&A; extracted decisions, action items, risks, and open questions maintain $\ge 85\%$ precision on manual audit with 100% verifiable message evidence links.

### Phase 6: Linux Packaging, Hardening & Release Readiness (Weeks 13–14)
* **Deliverables:** Native `.deb`, `.rpm`, Arch `PKGBUILD` (AUR), and single-file Linux AppImage build pipelines; XDG Background portal integration (`ashpd`); encrypted backup/export and full local wipe flows; 1M-message soak test and memory-leak profiling.
* **Acceptance Criteria:** Clean install and launch across Ubuntu 24.04/26.04, Fedora 42+, and Arch Linux on both Wayland (GNOME/KDE/Hyprland) and X11 with idle RAM under 120 MB at 1M messages.

---

## 10. Risk Register & Mandatory Mitigations

| Risk | Severity | Mandatory Mitigation Built Into Architecture |
| :--- | :--- | :--- |
| **Slack Rate Limiting or Session Revocation** | High | Enforce human-paced token-bucket delays with random jitter, strict `Retry-After` backoff, channel opt-out for noisy feeds, and zero polling during live operation (WebSocket-only). |
| **Silent Context Truncation in External LLM Servers** | High | Bypass Ollama's `/v1/chat/completions` completely in favor of native `/api/chat` with explicit `options.num_ctx`; query LM Studio's `max_context_length` and Unsloth Studio's `/v1/props` before assembling prompts. |
| **Unintended Host Tool Execution via Unsloth Studio** | High | Unconditionally pass `"enable_tools": false` in every Unsloth Studio API payload and delimit Slack text in passive transcript tags. |
| **Local LLM Hallucinations on Weak Models** | High | Combine cross-encoder reranking (`Qwen3Reranker`), chronological thread ordering, abstention thresholding, and deterministic Rust verification of every `[Mx]` citation tag. |
| **Slack Internal JSON Schema Drift** | Medium | Preserve untouched `raw_json` on every message row and use defensive deserialization (`#[serde(default)]`) so parser updates can re-normalize historical data without re-fetching from Slack. |
| **Chromium Binary Missing on Minimal Linux Distros** | Medium | Auto-detect `chromium`, `google-chrome`, `brave`, and `microsoft-edge` on `$PATH` during Step 2 login; if none exists, prompt the user with a single-click install command for their detected distro. |