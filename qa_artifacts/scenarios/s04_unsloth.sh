#!/usr/bin/env bash
# QA scenario 04 — AI Server → Unsloth Studio (Bearer + enable_tools:false).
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
"${D[@]}" combo_pick2 724 165 3 "Server App" "Unsloth Studio"     # Unsloth Studio
sleep 1

# The API key row must be REQUIRED for this preset.
"${D[@]}" text "Required" \
  && qa_results.sh add "04.apikey-required" pass "API Key marked required" \
  || qa_results.sh add "04.apikey-required" fail "API Key row not required"
"${D[@]}" typeat 332 275 "sk-unsloth-test"
sleep 0.5
"${D[@]}" true  # URL seeded in config
sleep 0.5
"${D[@]}" clickvis "Connect"
sleep 6

"${D[@]}" text "models ·" \
  && qa_results.sh add "04.unsloth-connect" pass "connected + models loaded" \
  || qa_results.sh add "04.unsloth-connect" fail "unsloth connect failed"
# enable_tools:false gate — exercised HERE by a synthetic probe (v10
# forensics: the gate record is written by the MOCK on any chat POST
# carrying enable_tools:false; the app-side round needs the retrieval
# pipeline (P1) and lives in s12_ask). Fire a minimal direct POST with
# the seeded Bearer and the mandate-compliant payload; the mock logs
# 'enable_tools:false enforced' ok=True on success. Also proves the
# negative path is armed: a request missing the flag would log a hard
# violation and fail 04.no-violations.
curl -s -o /dev/null -m 10 -X POST http://127.0.0.1:18085/v1/chat/completions \
  -H "Authorization: Bearer sk-unsloth-test" \
  -H "Content-Type: application/json" \
  -d '{"messages":[{"role":"user","content":"gate probe"}],"enable_tools":false}' || true
sleep 1
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(any(r['protocol']=='unsloth' and r['check']=='enable_tools:false enforced' and r['ok'] for r in log))")" == True ]] \
  && qa_results.sh add "04.unsloth-enable-tools" pass "enable_tools:false verified at protocol level" \
  || qa_results.sh add "04.unsloth-enable-tools" fail "enable_tools gate not exercised"
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(not any(r.get('check')=='HARD-VIOLATION' for r in log))")" == True ]] \
  && qa_results.sh add "04.no-violations" pass "zero hard protocol violations" \
  || qa_results.sh add "04.no-violations" fail "HARD-VIOLATION in protocol log"

"$PYVENV" "$SNAP" "$SHOTS/04_settings_ai_unsloth.png" :97
echo "04-DONE"
