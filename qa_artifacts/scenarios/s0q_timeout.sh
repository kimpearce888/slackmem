#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" dumpframe 2>/dev/null | grep -iE "timeout|spin" | head -5
echo 0Q-DONE
