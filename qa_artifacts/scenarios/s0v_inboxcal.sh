#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Inbox"; sleep 8
"$SYS_PY" "$PYDRIVE" dumpframe 2>/dev/null | grep -E "button|check box" | head -14
"$PYVENV" "$SNAP" /tmp/u19_inbox.png :97
echo 0V-DONE
