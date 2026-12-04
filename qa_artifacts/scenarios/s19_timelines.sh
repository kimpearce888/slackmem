#!/usr/bin/env bash
# QA scenario 19 — Timelines: chronological milestones + the Valkey 8
# supersession trail. The extraction watermark fix means a quiet
# workspace produces exactly ONE generation (no supersede trails), and
# the mock LLM only emits Postgres items — so the trail and the Valkey
# milestone are seeded explicitly (examples/seed_knowledge) while the
# app is running; the clustering worker's next tick picks them up and
# the live-refresh timer renders them.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Timelines"; sleep 3
"${D[@]}" text "All" \
  && qa_results.sh add "19.topic-chips" pass "topic chips rendered" \
  || qa_results.sh add "19.topic-chips" fail "no topic chips"

# Seed the trail + the Valkey milestone, then let the clustering worker
# (60s tick) and the view timer (15s) pick them up.
SLACKMEM_DATA_DIR="$SANDBOX/data/slackmem" \
  /tmp/my-project/slackmem/target/release/examples/seed_knowledge T08ACME99 >/dev/null
sleep 75

"${D[@]}" text "superseded by" \
  && qa_results.sh add "19.supersede-trail" pass "supersession trail rendered" \
  || qa_results.sh add "19.supersede-trail" fail "no supersede trail"
"$SYS_PY" "$PYDRIVE" dumpframe 2>/dev/null | grep -qi "valkey" \
  && qa_results.sh add "19.valkey-milestone" pass "Valkey 8 milestone present" \
  || qa_results.sh add "19.valkey-milestone" fail "valkey milestone missing"
# Milestones render UTC date labels (YYYY-MM-DD) — the sections exist.
"$SYS_PY" "$PYDRIVE" dumpframe 2>/dev/null | grep -qE "20[0-9]{2}-[0-9]{2}-[0-9]{2}" \
  && qa_results.sh add "19.chronological" pass "milestone sections rendered" \
  || qa_results.sh add "19.chronological" fail "no milestone sections"

"$PYVENV" "$SNAP" "$SHOTS/19_timelines_view.png" :97
qa_results.sh scan-applog
echo "19-DONE"
