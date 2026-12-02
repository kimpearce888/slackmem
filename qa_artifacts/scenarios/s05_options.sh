#!/usr/bin/env bash
# QA scenario 05 — Answer Style / Memory Window toggles + persistence
# across a Preferences close/reopen cycle.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "AI Server"; sleep 1.5
"${D[@]}" combo "Answer Style" "Balanced"; sleep 1
"${D[@]}" combo "Memory Window" "large_32K"; sleep 1
"${D[@]}" text "Request timeout (s)" \
  && qa_results.sh add "05.advanced-rows" pass "timeout/advanced rows present" \
  || qa_results.sh add "05.advanced-rows" fail "advanced rows missing"

# Close + reopen Preferences, then verify the persisted choices.
"${D[@]}" key Escape; sleep 2
"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "AI Server"; sleep 1.5
"${D[@]}" text "Balanced" \
  && qa_results.sh add "05.style-persist" pass "Answer Style persisted" \
  || qa_results.sh add "05.style-persist" fail "Answer Style not persisted"
"${D[@]}" text "large_32K" \
  && qa_results.sh add "05.window-persist" pass "Memory Window persisted" \
  || qa_results.sh add "05.window-persist" fail "Memory Window not persisted"

"$PYVENV" "$SNAP" "$SHOTS/05_settings_ai_options.png" :97
qa_results.sh scan-applog
echo "05-DONE"
