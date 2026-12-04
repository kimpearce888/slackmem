#!/usr/bin/env bash
# QA diag — does clicking a filter chip trigger refresh_cards? If cards
# appear after a chip click post-extraction, the inbox bug is only the
# missing refresh trigger (scenario-fixable); otherwise it's app-side.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Inbox"; sleep 3
FOUND=0
for _ in $(seq 1 14); do
  if grep -qE "accepted=[1-9]" "$SANDBOX/app.log" 2>/dev/null; then FOUND=1; break; fi
  sleep 10
done
echo "SCAN-ACCEPTED=$FOUND"

echo "=== click chip 'Decisions (0)' (exact label):"
"${D[@]}" click "Decisions (0)" && echo CHIP-CLICK-OK || echo CHIP-CLICK-FAIL
sleep 2
echo "=== tree after chip click:"
"${D[@]}" dumpframe 2>/dev/null | grep -E "Decisions \(|Action Items \(|Risks \(|Open Questions \(|button\|(Evidence|Mark|Resolve|Dismiss)|No knowledge|postgres|Postgres|runbook" | head -14 | cut -c1-74

"$PYVENV" "$SNAP" "$SHOTS/diag_inbox_chip.png" :97
echo "0k-DONE"
