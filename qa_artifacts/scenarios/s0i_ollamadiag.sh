#!/usr/bin/env bash
# QA diag — P2-1: after a protocol-verified Ollama connect the UI shows no
# model list. Dump the AI Server page a11y tree BEFORE and AFTER connect.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5   # AI Server tab

echo "=== BEFORE connect (model-ish rows):"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "model|qwen|server app|connect|badge|ollama" | head -14 | cut -c1-72

"${D[@]}" combo_pick2 724 165 2 "Server App" "Ollama"; sleep 1
"${D[@]}" clickvis "Connect"
sleep 9

echo "=== AFTER connect (model-ish rows):"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "model|qwen|badge|connect|disconnect|error|fail" | head -20 | cut -c1-72

"$PYVENV" "$SNAP" "$SHOTS/diag_ollama_after_connect.png" :97
echo "0i-DONE"
