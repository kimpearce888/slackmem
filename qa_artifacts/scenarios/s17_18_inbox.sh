#!/usr/bin/env bash
# QA scenarios 17+18 — Knowledge Inbox: extraction cards appear (incl.
# the 0.48-confidence noise item being filtered) and the Resolve action
# persists. Needs the LLM connected for the extraction worker.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# Setup: provider comes from config (unsloth_studio, seeded key) so the
# extraction worker builds its LLM handle at boot. Preferences must NOT
# be opened: the prefs bind race re-persists active_preset=custom_openai
# (QA-found bug) and the worker then silently skips every scan tick.

# The background scheduler scans every 20 s; fixtures are long settled.
# Give it up to ~100 s to fill the inbox.
"${D[@]}" click "Inbox"; sleep 3
FOUND=0
# Extraction starts after the first 20 s scan tick + LLM round-trip;
# the initial 10x10 s window closed just before the first card landed.
for _ in $(seq 1 16); do
  if grep -qE "extraction scan complete .*accepted=[1-9]" "$SANDBOX/app.log" 2>/dev/null; then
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

# The live-refresh timer (app fix) re-queries the store every 10s, so
# the cards render without any interaction; give it two-plus cycles
# after the extraction lands. (Chip clicks are FILTER toggles — the old
# click-to-refresh dance raced on the (0)/(1) label flip.)
sleep 22

# The low-confidence (0.48) noise item must be filtered.
LOW=$("$SYS_PY" "$PYDRIVE" dumpframe | grep -c "parser log" || true)
[[ "$LOW" -eq 0 ]] \
  && qa_results.sh add "17.noise-filtered" pass "0.48-confidence item absent" \
  || qa_results.sh add "17.noise-filtered" fail "low-confidence item leaked"

# All four kinds represented — one distinctive fixture keyword each
# (decision=Postgres 16, action_item=runbook, risk=logical replication,
# open_question=Graviton4).
check_kind() {  # <check-id> <keyword>
  "$SYS_PY" "$PYDRIVE" dumpframe 2>/dev/null | grep -q "$2" \
    && qa_results.sh add "17.kind-$1" pass "$1 card present" \
    || qa_results.sh add "17.kind-$1" fail "$1 missing"
}
check_kind "Decision" "Postgres 16"
check_kind "Action Item" "runbook"
check_kind "Risk" "logical replication"
check_kind "Open Question" "Graviton4"

# Evidence button opens the drawer at the cited thread.
"${D[@]}" click "Evidence"; sleep 3
"${D[@]}" text "Thread Inspector" \
  && qa_results.sh add "17.evidence-link" pass "evidence opens the thread drawer" \
  || qa_results.sh add "17.evidence-link" fail "evidence button failed"
"${D[@]}" click "Close inspector" >/dev/null 2>&1 || "$SYS_PY" "$PYDRIVE" key Escape
sleep 1

"$PYVENV" "$SNAP" "$SHOTS/17_knowledge_inbox.png" :97

# --- 18: filters + resolve persists -----------------------------------
"${D[@]}" click "Action Items (0)" >/dev/null 2>&1 || "${D[@]}" click "Action Items (1)" >/dev/null 2>&1
sleep 1
"${D[@]}" click "Resolve"; sleep 2
"$SYS_PY" "$PYDRIVE" dumpframe | grep -q "resolved" \
  && qa_results.sh add "18.resolve-status" pass "action item marked resolved" \
  || qa_results.sh add "18.resolve-status" fail "resolve action failed"
# Persistence: switch chips away and back; status stays resolved.
"${D[@]}" click "Decisions (0)" >/dev/null 2>&1 || "${D[@]}" click "Decisions (1)" >/dev/null 2>&1; sleep 1
"${D[@]}" click "Action Items (0)" >/dev/null 2>&1 || "${D[@]}" click "Action Items (1)" >/dev/null 2>&1; sleep 1
"$SYS_PY" "$PYDRIVE" dumpframe | grep -q "resolved" \
  && qa_results.sh add "18.status-persists" pass "resolved status persists" \
  || qa_results.sh add "18.status-persists" fail "status not persisted"
"$PYVENV" "$SNAP" "$SHOTS/18_knowledge_inbox_actions.png" :97
qa_results.sh scan-applog
echo "17-18-DONE"
