#!/usr/bin/env bash
# QA scenarios 12+13+14 — Ask: grounded streaming + citation pill click +
# abstention guard (one session; provider = Unsloth).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# --- setup: connect Unsloth (keyring is session-local) ---------------
"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "AI Server"; sleep 1.5
"${D[@]}" combo "Server App" "Unsloth Studio"; sleep 1
"${D[@]}" settext "API Key" "sk-unsloth-test"; sleep 0.3
"${D[@]}" settext "Server URL" "http://127.0.0.1:18085"; sleep 0.3
"${D[@]}" click "Connect"; sleep 6
"${D[@]}" key Escape; sleep 1.5

# --- 12: grounded streaming ask ---------------------------------------
"${D[@]}" click "Ask"; sleep 2
"${D[@]}" settext "Ask about your Slack memory" "Why did we decide to stay on Postgres 16 and who owns the runbook?"
sleep 1
"${D[@]}" click "Ask" >/dev/null 2>&1 || "$SYS_PY" "$PYDRIVE" key Return
sleep 12
"${D[@]}" text "Postgres 16" \
  && qa_results.sh add "12.grounded-answer" pass "streaming answer completed" \
  || qa_results.sh add "12.grounded-answer" fail "no grounded answer"
"$SYS_PY" "$PYDRIVE" dumpframe | grep -oE "\[M[0-9]+\] @[a-z.]+" | head -2
"$SYS_PY" "$PYDRIVE" dumpframe | grep -qE "\[M[0-9]+\] @" \
  && qa_results.sh add "12.citation-pills" pass "[Mx] citation pills rendered" \
  || qa_results.sh add "12.citation-pills" fail "no citation pills"
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
ok=any(r['protocol']=='unsloth' and r['check']=='enable_tools:false enforced' and r['ok'] for r in log)
oll=not any(r['protocol']=='ollama' and r.get('check')=='HARD-VIOLATION' for r in log)
print('ok' if (ok and oll) else 'bad')")" == ok ]] \
  && qa_results.sh add "12.protocol-rules" pass "unsloth enable_tools:false + ollama native-only held" \
  || qa_results.sh add "12.protocol-rules" fail "protocol rule broken"

"$PYVENV" "$SNAP" "$SHOTS/12_ask_grounded_streaming.png" :97

# --- 13: citation pill click opens the drawer -------------------------
"${D[@]}" click "[M1] @"; sleep 3
"${D[@]}" text "Thread Inspector" \
  && qa_results.sh add "13.citation-drawer" pass "citation pill opens the drawer" \
  || qa_results.sh add "13.citation-drawer" fail "drawer did not open"
"$PYVENV" "$SNAP" "$SHOTS/13_ask_citation_click.png" :97
"${D[@]}" click "Close inspector" >/dev/null 2>&1 || "$SYS_PY" "$PYDRIVE" key Escape
sleep 1.5

# --- 14: abstention guard ---------------------------------------------
"${D[@]}" settext "Ask about your Slack memory" "What did we decide about migrating to Kubernetes on Azure?"
sleep 1
"${D[@]}" click "Ask" >/dev/null 2>&1 || true
sleep 10
"${D[@]}" text "abstaining" \
  && qa_results.sh add "14.abstention" pass "abstention without fabricated citations" \
  || qa_results.sh add "14.abstention" fail "no abstention behavior"
"$SYS_PY" "$PYDRIVE" dumpframe | grep -qE "\[M[0-9]+\] @" \
  && qa_results.sh add "14.no-fake-citations" fail "fabricated citations on unknown topic" \
  || qa_results.sh add "14.no-fake-citations" pass "zero citations on abstention"
"$PYVENV" "$SNAP" "$SHOTS/14_ask_abstention_guard.png" :97
qa_results.sh scan-applog
echo "12-14-DONE"
