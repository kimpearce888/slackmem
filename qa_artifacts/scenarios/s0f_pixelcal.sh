#!/usr/bin/env bash
# QA diag — open Server App combo popup, snap item positions, pick Ollama.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" clickxy 724 165; sleep 1   # open Server App combo popup
"$PYVENV" "$SNAP" /tmp/prefs_combo_open.png :97
echo "combo opened"
echo "0F-DONE"
