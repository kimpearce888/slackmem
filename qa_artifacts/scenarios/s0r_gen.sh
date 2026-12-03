#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" dumpframe 2>/dev/null | sed -n '/Memory Window/,/Force JSON/p' | head -22
echo 0R-DONE
