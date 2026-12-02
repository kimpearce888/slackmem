#!/usr/bin/env bash
# QA scenario 10 — semantic-ish query + structured filter pills.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Search"; sleep 2
"${D[@]}" settext "Search… e.g." "#eng-platform database upgrade failover risk"
sleep 5

"${D[@]}" text "# eng-platform" \
  && qa_results.sh add "10.channel-pill" pass "channel filter pill rendered" \
  || qa_results.sh add "10.channel-pill" fail "no # eng-platform pill"
"${D[@]}" text "Postgres" \
  && qa_results.sh add "10.postgres-ranked" pass "Postgres thread in results" \
  || qa_results.sh add "10.postgres-ranked" fail "postgres thread missing"

"$PYVENV" "$SNAP" "$SHOTS/10_search_semantic_and_filters.png" :97
echo "10-DONE"
