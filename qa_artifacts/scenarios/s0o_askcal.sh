#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Ask"; echo "ask rc=$?"
sleep 2
"$PYVENV" "$SNAP" /tmp/u7_ask.png :97
"${D[@]}" dumpframe 2>/dev/null | grep -E "entry|text|button|Ask|Send|question" | head -12
echo 0O-DONE
