#!/usr/bin/env bash
# QA scenario 05 — Answer Style / Memory Window toggles + persistence
# across a Preferences close/reopen cycle.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# Pixel navigation helpers (a11y coords are garbage on this stack).
# Prefs tab bar (window offsets, y=715): 353=Slack Sync, 457=AI Server,
# 559=Intelligence, 660=Storage & Privacy.
ai_server_page() {
  "${D[@]}" click "Preferences"; sleep 2.5
  "${D[@]}" clickxy 457 715; sleep 1.2
}

ai_server_page
"${D[@]}" combo_pick2 758 574 1 "Answer Style" "balanced"     # Answer Style: balanced
sleep 1
"${D[@]}" combo_pick2 748 629 2 "Memory Window" "large_32k"     # Memory Window: large_32k
sleep 1
# AdwSpinRow titles are absent from this stack's a11y tree; its step is
# 10 per click, and values accumulate across runs in the shared sandbox,
# so the assertion is relative to the boot-time value.
P=$(python3 -c "
import tomllib
c = tomllib.load(open('$SANDBOX/config/slackmem/config.toml','rb'))
m = c['modules'].get('llm_providers', {})
print(int(m.get('request_timeout_secs', m.get('values', {}).get('request_timeout_secs', 120))))")
# Two "+" clicks: net +20 (the old + then - flow netted back to P and
# failed even when the spin worked). Escape first: a lingering combo
# popup swallows the click. "+" is PIL-measured at window offset
# (798,683) on the 1440x900 map; each step persists via connect_changed.
"${D[@]}" key Escape; sleep 1
"${D[@]}" clickxy 798 683; sleep 2     # "+": step is 10
"${D[@]}" clickxy 798 683; sleep 2     # "+" again: net +20
grep -q "request_timeout_secs = $((P + 20))" "$SANDBOX/config/slackmem/config.toml" \
  && qa_results.sh add "05.advanced-rows" pass "timeout spin persists ($((P+20)))" \
  || qa_results.sh add "05.advanced-rows" fail "timeout spin did not persist"

# Close + reopen Preferences, then verify the persisted choices.
"${D[@]}" clickxy 857 51            # close prefs (X button)
sleep 2
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5
"${D[@]}" text "balanced" \
  && qa_results.sh add "05.style-persist" pass "Answer Style persisted (balanced)" \
  || qa_results.sh add "05.style-persist" fail "Answer Style not persisted"
"${D[@]}" text "large_32k" \
  && qa_results.sh add "05.window-persist" pass "Memory Window persisted (large_32k)" \
  || qa_results.sh add "05.window-persist" fail "Memory Window not persisted"

"$PYVENV" "$SNAP" "$SHOTS/05_settings_ai_options.png" :97
qa_results.sh scan-applog
echo "05-DONE"
