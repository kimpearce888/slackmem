#!/usr/bin/env bash
# QA scenario 19 — Timelines: chronological milestones + the Valkey 8
# supersession trail.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Timelines"; sleep 3
"${D[@]}" text "All" \
  && qa_results.sh add "19.topic-chips" pass "topic chips rendered" \
  || qa_results.sh add "19.topic-chips" fail "no topic chips"

"${D[@]}" text "superseded by" \
  && qa_results.sh add "19.supersede-trail" pass "supersession trail rendered" \
  || qa_results.sh add "19.supersede-trail" fail "no supersede trail"
"$SYS_PY" "$PYDRIVE" dumpframe | grep -qi "valkey" \
  && qa_results.sh add "19.valkey-milestone" pass "Valkey 8 milestone present" \
  || qa_results.sh add "19.valkey-milestone" fail "valkey milestone missing"
"${D[@]}" text "milestones" \
  && qa_results.sh add "19.chronological" pass "milestone sections rendered" \
  || qa_results.sh add "19.chronological" fail "no milestone sections"

"$PYVENV" "$SNAP" "$SHOTS/19_timelines_view.png" :97
qa_results.sh scan-applog
echo "19-DONE"
