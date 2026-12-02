#!/usr/bin/env bash
# QA scenario 04 — AI Server → Unsloth Studio (Bearer + enable_tools:false).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "AI Server"; sleep 1.5
"${D[@]}" combo "Server App" "Unsloth Studio"; sleep 1

# The API key row must be REQUIRED for this preset.
"${D[@]}" text "Required" \
  && qa_results.sh add "04.apikey-required" pass "API Key marked required" \
  || qa_results.sh add "04.apikey-required" fail "API Key row not required"
"${D[@]}" settext "API Key" "sk-unsloth-test"; sleep 0.5
"${D[@]}" settext "Server URL" "http://127.0.0.1:18085"; sleep 0.5
"${D[@]}" click "Connect"; sleep 6

"${D[@]}" text "models ·" \
  && qa_results.sh add "04.unsloth-connect" pass "connected + models loaded" \
  || qa_results.sh add "04.unsloth-connect" fail "unsloth connect failed"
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
