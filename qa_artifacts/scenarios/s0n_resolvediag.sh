#!/usr/bin/env bash
# QA diag — resolve lifecycle ground truth. Does Resolve persist and the
# open-filter then hide the card (timer refresh), or does the resolve
# itself fail? States: A=after cards render, B=immediately after Resolve,
# C=one timer cycle later. Plus DB truth via dump_knowledge.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Inbox"; sleep 3
FOUND=0
for _ in $(seq 1 14); do
  if grep -qE "accepted=[1-9]" "$SANDBOX/app.log" 2>/dev/null; then FOUND=1; break; fi
  sleep 10
done
echo "SCAN-ACCEPTED=$FOUND"
sleep 22   # two timer cycles

echo "=== STATE A (counts + card present):"
"${D[@]}" dumpframe 2>/dev/null | grep -E "Decisions \(|Action Items \(|Risks \(|Open Questions \(|runbook" | head -6 | cut -c1-72

"${D[@]}" click "Action Items (0)" >/dev/null 2>&1 || "${D[@]}" click "Action Items (1)" >/dev/null 2>&1
sleep 1
"${D[@]}" click "Resolve"; sleep 1.5
echo "=== STATE B (immediately after Resolve):"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "resolved|runbook|No knowledge" | head -4 | cut -c1-72

sleep 12   # one timer cycle with the open-only filter
echo "=== STATE C (after timer refresh):"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "resolved|runbook|No knowledge|Decisions \(|Action Items \(" | head -6 | cut -c1-72

echo "=== DB truth:"
"$SYS_PY" /tmp/my-project/slackmem/examples/run_dump_knowledge.py 2>/dev/null || \
  SLACKMEM_DATA_DIR="$SANDBOX/data/slackmem" /tmp/my-project/slackmem/target/release/examples/dump_knowledge T08ACME99 2>&1 | grep -E "KNOWLEDGE_TOTAL|ROW|INBOX" | head -8

echo "=== applog resolve/supersede:"
grep -iE "set_item_status|resolve|supersede" "$SANDBOX/app.log" | tail -4 | cut -c1-100
"$PYVENV" "$SNAP" "$SHOTS/diag_resolve_lifecycle.png" :97
echo "0n-DONE"
