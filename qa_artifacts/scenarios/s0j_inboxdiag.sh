#!/usr/bin/env bash
# QA diag — extraction writes items (app.log accepted=N) but the inbox UI
# shows (0). Test the stale-view hypothesis: re-navigate to Inbox after
# the scan lands, then dump counts + card-row buttons.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Inbox"; sleep 3
FOUND=0
for _ in $(seq 1 14); do
  if grep -qE "accepted=[1-9]" "$SANDBOX/app.log" 2>/dev/null; then FOUND=1; break; fi
  sleep 10
done
echo "SCAN-ACCEPTED=$FOUND"

echo "=== BEFORE re-nav (counts + buttons):"
"${D[@]}" dumpframe 2>/dev/null | grep -E "Decisions \(|Action Items \(|Risks \(|Open Questions \(|button\|(Evidence|Mark|Resolve|Open)" | head -10 | cut -c1-70

"${D[@]}" click "Timelines"; sleep 1.5
"${D[@]}" click "Inbox"; sleep 2.5
echo "=== AFTER re-nav:"
"${D[@]}" dumpframe 2>/dev/null | grep -E "Decisions \(|Action Items \(|Risks \(|Open Questions \(|button\|(Evidence|Mark|Resolve|Open)|No knowledge" | head -12 | cut -c1-70

echo "=== card rows (first 6 non-empty lines):"
"${D[@]}" dumpframe 2>/dev/null | grep -vE "^\s*$" | grep -A2 -iE "postgres|runbook|risk|question|lock-in" | head -14 | cut -c1-72

"$PYVENV" "$SNAP" "$SHOTS/diag_inbox_renav.png" :97
echo "0j-DONE"
