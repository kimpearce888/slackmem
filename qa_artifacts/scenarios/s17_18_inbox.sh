#!/usr/bin/env bash
# QA scenarios 17+18 — Knowledge Inbox: extraction cards appear (incl.
# the 0.48-confidence noise item being filtered) and the Resolve action
# persists. Needs the LLM connected for the extraction worker.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# Setup: connect Unsloth (session-local keyring).
"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "AI Server"; sleep 1.5
"${D[@]}" combo "Server App" "Unsloth Studio"; sleep 1
"${D[@]}" settext "API Key" "sk-unsloth-test"; sleep 0.3
"${D[@]}" settext "Server URL" "http://127.0.0.1:18085"; sleep 0.3
"${D[@]}" click "Connect"; sleep 5
"${D[@]}" key Escape; sleep 1

# The background scheduler scans every 20 s; fixtures are long settled.
# Give it up to ~100 s to fill the inbox.
"${D[@]}" click "Inbox"; sleep 3
FOUND=0
for _ in 1 2 3 4 5 6 7 8 9 10; do
  if "${D[@]}" text "Decision" >/dev/null 2>&1 && \
     "$SYS_PY" "$PYDRIVE" dumpframe | grep -qE "Decisions \([1-9]"; then
    FOUND=1; break
  fi
  sleep 10
  "$SYS_PY" "$PYDRIVE" dumpframe >/dev/null 2>&1 || true
done
if [[ $FOUND -eq 1 ]]; then
  qa_results.sh add "17.cards-appear" pass "extraction cards in the inbox"
else
  qa_results.sh add "17.cards-appear" fail "no knowledge cards after wait"
fi

# The low-confidence (0.48) noise item must be filtered.
LOW=$("$SYS_PY" "$PYDRIVE" dumpframe | grep -c "vendor lock-in on the current" || true)
[[ "$LOW" -eq 0 ]] \
  && qa_results.sh add "17.noise-filtered" pass "0.48-confidence item absent" \
  || qa_results.sh add "17.noise-filtered" fail "low-confidence item leaked"

# All four kinds represented.
for kind in "Decision" "Action Item" "Risk" "Open Question"; do
  "$SYS_PY" "$PYDRIVE" dumpframe | grep -q "$kind" \
    && qa_results.sh add "17.kind-$kind" pass "$kind card present" \
    || qa_results.sh add "17.kind-$kind" fail "$kind missing"
done

# Evidence button opens the drawer at the cited thread.
"${D[@]}" click "Evidence"; sleep 3
"${D[@]}" text "Thread Inspector" \
  && qa_results.sh add "17.evidence-link" pass "evidence opens the thread drawer" \
  || qa_results.sh add "17.evidence-link" fail "evidence button failed"
"${D[@]}" click "Close inspector" >/dev/null 2>&1 || "$SYS_PY" "$PYDRIVE" key Escape
sleep 1

"$PYVENV" "$SNAP" "$SHOTS/17_knowledge_inbox.png" :97

# --- 18: filters + resolve persists -----------------------------------
"${D[@]}" click "Assigned to Me"; sleep 1
"${D[@]}" click "Action Items" >/dev/null 2>&1; sleep 1
"${D[@]}" click "Resolve"; sleep 2
"$SYS_PY" "$PYDRIVE" dumpframe | grep -q "resolved" \
  && qa_results.sh add "18.resolve-status" pass "action item marked resolved" \
  || qa_results.sh add "18.resolve-status" fail "resolve action failed"
# Persistence: switch chips away and back; status stays resolved.
"${D[@]}" click "Decisions" >/dev/null 2>&1; sleep 1
"${D[@]}" click "Action Items" >/dev/null 2>&1; sleep 1
"$SYS_PY" "$PYDRIVE" dumpframe | grep -q "resolved" \
  && qa_results.sh add "18.status-persists" pass "resolved status persists" \
  || qa_results.sh add "18.status-persists" fail "status not persisted"
"$PYVENV" "$SNAP" "$SHOTS/18_knowledge_inbox_actions.png" :97
qa_results.sh scan-applog
echo "17-18-DONE"
