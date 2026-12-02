#!/usr/bin/env bash
# QA scenario 07 — Intelligence tab: extraction kind switches, chatter
# filter, battery/idle toggles, wait-after-reply spin.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "Intelligence"; sleep 1.5

"${D[@]}" text "Knowledge extraction" \
  && qa_results.sh add "07.tab-live" pass "Intelligence page renders (real Adw page)" \
  || qa_results.sh add "07.tab-live" fail "fallback page shown"

"${D[@]}" switch "Decisions" on; sleep 0.5
"${D[@]}" switch "Action Items" on; sleep 0.5
"${D[@]}" switch "Risks" off; sleep 0.5
"${D[@]}" switch "Open Questions" on; sleep 0.5
"${D[@]}" switch "Casual-chatter filter" on; sleep 0.5
"${D[@]}" switch "Scan on battery" on; sleep 0.5
"${D[@]}" switch "Idle gate" on; sleep 0.5

# Spin: raise wait-after-reply then back to 30.
"${D[@]}" spin "Wait after reply" 45; sleep 0.5
"${D[@]}" spin "Wait after reply" 30; sleep 0.5

# Persistence: the knobs land in config.toml under settings.intelligence.
sleep 2
python3 - <<'PY'
import pathlib, tomllib
cfg = pathlib.Path("/tmp/my-project/slackmem/qa_artifacts/sandbox/config/slackmem/config.toml")
data = tomllib.loads(cfg.read_text()) if cfg.exists() else {}
knobs = data.get("modules", {}).get("settings.intelligence", {})
checks = {
    "extract_risks": False,       # toggled OFF above
    "extract_decisions": True,
    "casual_chatter_filter": True,
    "scan_on_battery": True,
    "idle_gate": True,
}
bad = [k for k, want in checks.items() if knobs.get(k, None) != want]
print("KNOBS-PERSIST", "ok" if not bad else f"failed:{bad}", knobs.get("wait_after_reply_secs"))
PY
[[ "$(python3 - <<'PY'
import pathlib, tomllib
cfg = pathlib.Path("/tmp/my-project/slackmem/qa_artifacts/sandbox/config/slackmem/config.toml")
data = tomllib.loads(cfg.read_text()) if cfg.exists() else {}
knobs = data.get("modules", {}).get("settings.intelligence", {})
checks = {"extract_risks": False, "extract_decisions": True,
          "casual_chatter_filter": True, "scan_on_battery": True, "idle_gate": True}
bad = [k for k, want in checks.items() if knobs.get(k, None) != want]
print("ok" if not bad else "bad")
PY
)" == ok ]] \
  && qa_results.sh add "07.knobs-persist" pass "toggles persisted to config.toml" \
  || qa_results.sh add "07.knobs-persist" fail "knobs missing from config.toml"

# Restore risks ON for the extraction scenarios.
"${D[@]}" switch "Risks" on; sleep 0.5
"$PYVENV" "$SNAP" "$SHOTS/07_settings_intelligence.png" :97
echo "07-DONE"
