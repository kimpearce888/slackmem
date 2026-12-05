#!/usr/bin/env bash
# QA diag — what does the Evidence click actually do? Dump the a11y tree
# + screenshot right after: does the shell action fire, does the drawer
# sidebar open, what does the drawer stack show (empty state?).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Inbox"; sleep 3
FOUND=0
for _ in $(seq 1 14); do
  if grep -qE "accepted=[1-9]" "$SANDBOX/app.log" 2>/dev/null; then FOUND=1; break; fi
  sleep 10
done
echo "SCAN-ACCEPTED=$FOUND"; sleep 5

"${D[@]}" click "Evidence"; sleep 3
echo "=== tree after Evidence (thread/inspector/empty lines):"
"$SYS_PY" "$PYDRIVE" dumpframe 2>/dev/null | grep -iE "thread|inspector|empty|No module|close" | head -10 | cut -c1-76
"$PYVENV" "$SNAP" "$SHOTS/diag_s0p_evidence.png" :97

echo "=== applog around the click:"
grep -iE "open-thread-drawer|OpenThreadDrawer|drawer" "$SANDBOX/app.log" | tail -3 | cut -c1-96
echo "0p-DONE"
