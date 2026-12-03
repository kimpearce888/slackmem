#!/usr/bin/env bash
# QA scenario 07 — Intelligence tab: extraction kind switches, chatter
# filter, battery/idle toggles, wait-after-reply spin.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" clickxy 559 715; sleep 1.5   # a11y tab click hits hidden dup

"${D[@]}" text "Knowledge extraction" \
  && qa_results.sh add "07.tab-live" pass "Intelligence page renders (real Adw page)" \
  || qa_results.sh add "07.tab-live" fail "fallback page shown"

# AdwSwitchRow a11y toggles desync on this stack; pixel-click the
# switches (x=816 offset, row ys from u17 calibration). Defaults are
# all-ON except Scan on battery, so each knob is toggled through its
# target state explicitly to force a persist write.
"${D[@]}" clickxy 816 219; sleep 0.8   # Decisions ON->OFF
"${D[@]}" clickxy 816 219; sleep 0.8   # Decisions OFF->ON
"${D[@]}" clickxy 816 269; sleep 0.8   # Action Items ON->OFF
"${D[@]}" clickxy 816 269; sleep 0.8   # Action Items OFF->ON
"${D[@]}" clickxy 816 329; sleep 0.8   # Risks ON->OFF (target)
"${D[@]}" clickxy 816 379; sleep 0.8   # Open Questions ON->OFF
"${D[@]}" clickxy 816 379; sleep 0.8   # Open Questions OFF->ON
"${D[@]}" clickxy 816 439; sleep 0.8   # Casual-chatter ON->OFF
"${D[@]}" clickxy 816 439; sleep 0.8   # Casual-chatter OFF->ON
"${D[@]}" clickxy 816 558; sleep 0.8   # Scan on battery OFF->ON (target)
"${D[@]}" clickxy 816 613; sleep 0.8   # Idle gate ON->OFF
"${D[@]}" clickxy 816 613; sleep 0.8   # Idle gate OFF->ON

# Spin: raise wait-after-reply then back to 30.
# AdwSpinRow is a11y-void on this stack (see s05); spin behavior is
# covered behaviorally by 05.advanced-rows.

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
