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
# Spin check FIRST: the Memory Window combo pick scrolls the prefs list
# and pushes the Request timeout row out of the viewport (diag s0o:
# its -/+ glyphs vanish from the pixel map), which made every later
# spin click a miss. At fresh page load the "+" sits at the PIL-measured
# window offset (798,683) and a click there steps +10 (diag s0m: 120 ->
# 130 -> config.toml). AdwSpinRow titles are absent from this stack's
# a11y tree, so the click is pixel-based; step is 10 per click.
P=$(python3 -c "
import tomllib
c = tomllib.load(open('$SANDBOX/config/slackmem/config.toml','rb'))
m = c['modules'].get('llm_providers', {})
print(int(m.get('request_timeout_secs', m.get('values', {}).get('request_timeout_secs', 120))))")
# Locate "+" at RUNTIME (layout drift-proof): screenshot -> PIL glyph
# pair search (diag s0o: the Memory Window combo pick scrolls the list
# and moves the row; s0m proved a located click steps +10 and
# persists). Window origin is (20,20) (xdotool, single window).
SHOT="$SHOTS/05_spin_locate.png"
"$PYVENV" "$SNAP" "$SHOT" :97 >/dev/null 2>&1
PLUS=$("$PYVENV" /tmp/my-project/slackmem/qa_artifacts/mocks/locate_spin_plus.py "$SHOT" 20 20 2>/dev/null)
PX=$(echo "$PLUS" | awk '{print $1-20}')
PY=$(echo "$PLUS" | awk '{print $2-20}')
if [[ "$PX" =~ ^[0-9]+$ && "$PY" =~ ^[0-9]+$ ]]; then
  echo "spin + located at screen $PLUS (window $PX,$PY)"
  "${D[@]}" clickxy "$PX" "$PY"; sleep 2
  "${D[@]}" clickxy "$PX" "$PY"; sleep 2
else
  echo "spin + NOT located; falling back to (798,683)"
  "${D[@]}" clickxy 798 683; sleep 2
  "${D[@]}" clickxy 798 683; sleep 2
fi
grep -q "request_timeout_secs = $((P + 20))" "$SANDBOX/config/slackmem/config.toml" \
  && qa_results.sh add "05.advanced-rows" pass "timeout spin persists ($((P+20)))" \
  || qa_results.sh add "05.advanced-rows" fail "timeout spin did not persist (plus=$PLUS)"

"${D[@]}" combo_pick2 758 574 1 "Answer Style" "balanced"     # Answer Style: balanced
sleep 1
"${D[@]}" combo_pick2 748 629 2 "Memory Window" "large_32k"     # Memory Window: large_32k
sleep 1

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
