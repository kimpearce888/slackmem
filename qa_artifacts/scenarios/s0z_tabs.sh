#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 559 715; sleep 1.2
"$PYVENV" "$SNAP" /tmp/u17_intel.png :97
"${D[@]}" dumpframe 2>/dev/null | grep -E "label|check box|toggle" | head -12
echo "--- storage:"
"${D[@]}" clickxy 660 715; sleep 1.2
"$PYVENV" "$SNAP" /tmp/u18_storage.png :97
"${D[@]}" dumpframe 2>/dev/null | grep -E "label|button" | head -12
echo 0Z-DONE
