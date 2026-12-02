#!/usr/bin/env bash
# QA scenario 09 — Search: exact lexical hit for the ENG-402 ticket.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# The sidebar nav rows are stack sidebar items.
"${D[@]}" click "Search"; sleep 2

"${D[@]}" settext "Search… e.g." "ENG-402"; sleep 4

"${D[@]}" text "ENG-402" \
  && qa_results.sh add "09.lexical-hit" pass "ticket found in results" \
  || qa_results.sh add "09.lexical-hit" fail "no ENG-402 result"
"${D[@]}" text "Inspect thread" \
  && qa_results.sh add "09.snippet-row" pass "result row + inspect action present" \
  || qa_results.sh add "09.snippet-row" fail "no inspectable result row"

"$PYVENV" "$SNAP" "$SHOTS/09_search_lexical_exact.png" :97
echo "09-DONE"
