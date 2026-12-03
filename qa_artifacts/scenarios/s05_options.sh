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
"${D[@]}" text "Request timeout (s)" \
  && qa_results.sh add "05.advanced-rows" pass "timeout/advanced rows present" \
  || qa_results.sh add "05.advanced-rows" fail "advanced rows missing"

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
