#!/usr/bin/env bash
# QA diag — open Preferences and dump the a11y tree for label calibration.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"                 # header gear button
sleep 2
echo "=== prefs frame:"
"${D[@]}" dumpframe 2>/dev/null | head -100
echo "=== 01-DIAG-DONE"
