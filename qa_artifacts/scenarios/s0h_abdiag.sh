#!/usr/bin/env bash
# QA diag — controlled Preferences click: long-timeout click, then check
# whether the prefs page actually opens in the a11y tree.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences" 90 && echo AB-CLICK-OK || echo AB-CLICK-FAIL
sleep 3
echo "=== prefs markers in tree:"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "Database|Vector|Storage|Provider|dialog|Preferences" | head -12 | cut -c1-70
echo "=== 0h-AB-DONE"
