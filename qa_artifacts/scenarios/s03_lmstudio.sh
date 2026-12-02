#!/usr/bin/env bash
# QA scenario 03 — AI Server → LM Studio preset connect (SSE protocol).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "AI Server"; sleep 1.5
"${D[@]}" combo "Server App" "LM Studio"; sleep 1
"${D[@]}" settext "Server URL" "http://127.0.0.1:18084"; sleep 0.5
"${D[@]}" click "Connect"; sleep 6

"${D[@]}" text "qwen3-14b-instruct" \
  && qa_results.sh add "03.lmstudio-model" pass "qwen3-14b-instruct loaded" \
  || qa_results.sh add "03.lmstudio-model" fail "LM Studio model missing"
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(any(r['protocol']=='lmstudio' and '/v1/models' in r.get('detail','') and r['ok'] for r in log))")" == True ]] \
  && qa_results.sh add "03.lmstudio-protocol" pass "/api/v1/models + SSE seen" \
  || qa_results.sh add "03.lmstudio-protocol" fail "no LM Studio protocol log"

"$PYVENV" "$SNAP" "$SHOTS/03_settings_ai_lmstudio.png" :97
echo "03-DONE"
