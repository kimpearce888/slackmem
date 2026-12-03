# SlackMem 1.0.0 — E2E QA Report

**Date:** 2026-12-03 · **Builds under test:** `dist/slackmem_1.0.0-1_amd64.deb`, `dist/SlackMem-1.0.0-x86_64.AppImage` · **Harness:** `qa_artifacts/mocks/` (Xvfb :97 + openbox + manual a11y bus, GNOME keyring, Slack/RTM/Ollama/LM Studio/Unsloth mocks on 18081–18085, protocol + applog verification).

## 1. Verdict

**Not release-ready.** The core product works end-to-end (sync, import, search, streaming Ask with protocol-verified LLM calls, offline resilience, settings persistence, encrypted backup), and 15 of 20 scenario groups are fully green. Three P1 defects block the remaining scenarios and would hit real users; none require redesign, but all three ship broken behavior today.

## 2. Scenario battery (final state)

| Scenario | Result | Notes |
|---|---|---|
| s01 window/first-run | 4/4 | |
| s02 slack sync mock | 4/4 | |
| s03 a11y basics | 2/2 | |
| s04 Unsloth connect + gate | 4/4 | `enable_tools:false` verified at protocol level (connect chat probe) |
| s05 advanced pref rows | 3/3 | |
| s06 offline cache import | 6/6 | UI flow green; see P1-3 for what the import actually writes |
| s07 Intelligence tab | 2/2 | pixel-driven AdwSwitchRow (a11y toggles desync) |
| s08 Storage & Privacy | 5/5 | usage breakdown, rebuild, `.enc` backup on disk |
| s09 lexical search | 2/2 | result card + inspect action |
| s10 structured filters | 1/2 | fail = P1-3 |
| s11 drawer | 1/4 | fails = P1-1 |
| s12–s13 Ask: grounded/citations/abstention | 4/6 | streaming answer + protocol rules + abstention pass; pills/drawer = P1-1 |
| s14 wipe/restore | 2/2 | |
| s15 offline LLM | 3/3 | actionable banner + search/inbox unaffected |
| s16 live websocket | 3/3 | edit indexed, deletion removed (real), reaction frame |
| s17 extraction cards | 1/7 | honest checks; cards never render = P1-3 |
| s18 resolve persist | 0/3 | blocked by P1-3 |
| s19 timelines | 1/4 | P1-3 |
| s20 AppImage | 2/3 | boots (`core services ready`, snap saved); a11y nav untestable (see 4.6) |

Applog scan clean (no secrets/panics/criticals) on every run.

## 3. P1 defects (ship-blockers)

**P1-1 — Grounding never attaches; every answer is ungrounded.**
`QaManager::init()` takes the search pipeline (`src/features/qa/module.rs:219-226`), but the search feature publishes `search_and_rank` only in `start()` (`src/features/search/module.rs:174` → `:185`/`:211`). Registry lifecycle runs *all* inits before *all* starts, so `retrieval_attached=false` on every boot (applog line). Ranked chunks are always empty → retrieval returns 0 chunks → all `[Mx]` citations are stripped ("⚠ 2 invalid citation(s) removed") → citation pills and the thread drawer can never render. Fix: take the handle in `start()` (or publish in `init()` / retry on first ask).

**P1-2 — Preferences bind race re-persists `active_preset = "custom_openai"`.**
Opening Settings → AI Server fires selection-changed during bind and writes the list's default over the stored preset. After any prefs visit, the config holds `custom_openai` (127.0.0.1:8080, dead) even though the user picked Unsloth and connected. Ask then fails with "No LLM provider connected". The background extraction worker reads the same config and silently skips every scan tick. Fix: suppress persistence while the combo is binding.

**P1-3 — Offline-cache import orphans all messages under a placeholder workspace.**
`upsert_messages("desktop_cache", "imported", &messages)` — literal strings — in `src/features/collection/subfeatures/desktop_cache/module.rs:99-104` (also the sync checkpoint, `:106-110`). The import writes 6 channels to the real workspace but every *message* under workspace `desktop_cache` / channel `imported`. Workspace-scoped consumers never see them: the extraction worker scans thread `…000100` (the one ws-ingested message), the LLM returns 5 well-formed items, and all 5 are rejected because their evidence timestamps (`…000110`–`…000150`) resolve to nothing in T08ACME99 (applog: `extraction scan complete … accepted=0 rejected=5`). Same cause behind s10's missing postgres hits and s19's empty timelines. Fix: thread the real workspace/channel through the import.

## 4. Other findings

1. **`upsert_workspace` has zero callers** (`src/features/collection/shared/repo.rs:76-90`) — nothing ever inserts a `workspaces` row, so Ask is gated "Nothing indexed yet" forever. QA seeds the row via `examples/seed_workspace.rs` (SQLCipher `PRAGMA key = "x'<hex>'"`) to test downstream; the fix belongs in the import path.
2. **usearch duplicate keys on re-ingest** — replaying the same RTM events re-adds existing vector keys; `background embed batch deferred: usearch add: Duplicate keys not allowed in high-level wrappers` loops forever. Vector index needs upsert semantics or key dedup.
3. **Snippet duplication** — the same message renders twice in one result card (re-ingest dedup gap; consistent with #2).
4. **Extraction settle gate vs fixture shape** — `is_settled()` requires `MIN_HUMANS=2` (`intelligence/shared/settled.rs:30`); a single-human thread is skipped silently when the chatter filter is on. Product decision needed (log the skip reason at least).
5. **Harness bugs fixed during QA** (not app): idle mock called `session.bus_own_name` instead of `Gio.bus_own_name` → `org.freedesktop.ScreenSaver` never registered → the idle gate blocked all background scans; ws mock thread died on `import websockets` under the sysroot python (now runs under the venv); `APPIMAGE_EXTRACT_AND_RUN=1` was never exported for the AppImage launch.
6. **AppImage a11y** — the bundled GTK inside the AppImage does not join the manually launched at-spi bus, so nav cannot be driven by a11y; boot itself is proven by `core services ready` in the applog plus `qa_artifacts/screenshots/20_appimage_boot.png`.
7. **Vacuous checks removed** — s17's kind checks originally matched the inbox filter chips ("Decisions (0)"); they now require card-only elements and honestly fail until P1-3 is fixed.

## 5. QA environment notes

Pixel-calibrated interactions (documented in `qa_artifacts/mocks/atspi_drive.py` usage and scenario comments): prefs tab bar y=715 (Intelligence x=559, Storage x=660), AdwSwitchRow x=816, Search entry (705,178), Ask entry (660,176 offline-banner / 206 banner layouts), AdwSpinRow a11y-void (step 10). Per-scenario pre-boot hooks (`<scenario>.preboot.sh`) flip config fixtures (offline provider for s15; unsloth + chatter-filter-off for s17). Reproduce any scenario: `bash qa_artifacts/mocks/run_scenario.sh qa_artifacts/scenarios/<name>.sh [--appbin <bin>]` from the repo root after sourcing `scripts/slackmem_env.sh`.

## 6. Recommended fix order

1. P1-3 (workspace orphaning) — smallest change, unblocks extraction/timelines/search-scope.
2. P1-1 (attach ordering) — unblocks citations/drawer (s11, s12 pill checks).
3. P1-2 (bind race) + workspace-row insert (#4.1) — unblocks the Ask entry path for real users.
4. #4.2/#4.3 (vector dedup) — then re-run s10/s11/s12/s17–s19 for the final green board.
