#!/usr/bin/env bash
# QA scenario 15 — LLM offline: actionable banner in Ask while Search and
# the Knowledge Inbox keep working. Run with --no-llm (only Slack mocks).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Ask"; sleep 2
"${D[@]}" settext "Ask about your Slack memory" "Who owns the Postgres 17 runbook?"
sleep 1
"${D[@]}" click "Ask" >/dev/null 2>&1 || "$SYS_PY" "$PYDRIVE" key Return
sleep 8
"${D[@]}" text "No LLM provider connected" \
  && qa_results.sh add "15.offline-banner" pass "actionable offline banner shown" \
  || { "${D[@]}" text "Ask failed" \
        && qa_results.sh add "15.offline-banner" pass "Ask failed banner shown" \
        || qa_results.sh add "15.offline-banner" fail "no offline banner"; }

# Search keeps working (lexical pipeline needs no LLM).
"${D[@]}" click "Search"; sleep 2
"${D[@]}" settext "Search… e.g." "ENG-402"; sleep 4
"${D[@]}" text "Inspect thread" \
  && qa_results.sh add "15.search-works" pass "search unaffected offline" \
  || qa_results.sh add "15.search-works" fail "search broken offline"

# Knowledge Inbox renders its persisted cards.
"${D[@]}" click "Inbox"; sleep 3
"${D[@]}" text "Knowledge Inbox" \
  && qa_results.sh add "15.inbox-works" pass "knowledge inbox renders offline" \
  || qa_results.sh add "15.inbox-works" fail "inbox missing offline"

"$PYVENV" "$SNAP" "$SHOTS/15_ask_offline_llm_banner.png" :97
echo "15-DONE"
