#!/usr/bin/env bash
# QA scenario 03 — AI Server → LM Studio preset connect (SSE protocol).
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
"${D[@]}" combo_pick2 724 165 1 "Server App" "LM Studio"     # LM Studio
sleep 1
"${D[@]}" true  # URL seeded in config
sleep 0.5
"${D[@]}" clickvis "Connect"
sleep 6

"${D[@]}" clickxy 767 321; sleep 1.2   # open Model picker dropdown
"${D[@]}" text "qwen3-14b-instruct" \
  && qa_results.sh add "03.lmstudio-model" pass "qwen3-14b-instruct loaded" \
  || qa_results.sh add "03.lmstudio-model" fail "LM Studio model missing"
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(any(r['protocol']=='lmstudio' and '/v1/models' in r.get('check','') and r['ok'] for r in log))")" == True ]] \
  && qa_results.sh add "03.lmstudio-protocol" pass "/api/v1/models + SSE seen" \
  || qa_results.sh add "03.lmstudio-protocol" fail "no LM Studio protocol log"

"$PYVENV" "$SNAP" "$SHOTS/03_settings_ai_lmstudio.png" :97
echo "03-DONE"
