#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" combo_pick2 724 165 2 "Server App" "Ollama"
echo "=== dump around Server App:"
"${D[@]}" dumpframe 2>/dev/null | grep -nE "Server App|Ollama|combo|menu" | head -12
echo 0H-DONE
