#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Search"; sleep 2
"$PYVENV" "$SNAP" /tmp/u13_search.png :97
"${D[@]}" dumpframe 2>/dev/null | grep -E "entry|text|Search" | head -8
echo 0W-DONE
