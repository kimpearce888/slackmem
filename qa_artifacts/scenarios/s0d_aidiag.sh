#!/usr/bin/env bash
# QA diag — AI Server page: structure + connect flow probe.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "AI Server"; sleep 1.5
echo "=== AI Server page:"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "combo|Server|Connect|API Key|Policy|Model|URL" | head -24
echo "=== combo select:"
"${D[@]}" combo "Server App" "Ollama"; echo "combo rc=$?"
sleep 1
"${D[@]}" settext "Server URL" "http://127.0.0.1:18083"; echo "settext rc=$?"
sleep 0.5
"${D[@]}" click "Connect"; echo "click rc=$?"
sleep 6
echo "=== post-connect page:"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "model|connected|latency|badge|error|fail" | head -12
echo "=== protocol tail:"
tail -6 "$SANDBOX/protocol_log.json" 2>/dev/null || echo none
echo "=== 02-DIAG-DONE"
