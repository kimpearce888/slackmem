#!/usr/bin/env bash
# QA scenario 16 — live WebSocket events: message / message_changed /
# reaction_added / message_deleted reflected in search.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# Let the backfill settle (~20 s), then arm the RTM replay.
sleep 22
python3 - <<'PY'
import json, pathlib
sandbox = pathlib.Path("/tmp/my-project/slackmem/qa_artifacts/sandbox")
events = [
    {"type": "message", "channel": "C01PLAT01", "user": "U03DEVON3",
     "text": "Published the draft PG 17 runbook to internal docs.",
     "ts": "1760784000.000600", "thread_ts": "1760438400.000100",
     "event_ts": "1760784000.000600"},
    {"type": "message", "subtype": "message_changed", "channel": "C01PLAT01",
     "ts": "1760784060.000605",
     "message": {"type": "message", "user": "U03DEVON3",
                 "text": "Published the draft PG 17 runbook and soak-test checklist to internal docs.",
                 "ts": "1760784000.000600", "thread_ts": "1760438400.000100",
                 "edited": {"user": "U03DEVON3", "ts": "1760784060.000000"}},
     "event_ts": "1760784060.000605"},
    {"type": "reaction_added", "user": "U02SARAH2", "reaction": "white_check_mark",
     "item": {"type": "message", "channel": "C01PLAT01", "ts": "1760784000.000600"},
     "event_ts": "1760784090.000610"},
    {"type": "message", "subtype": "message_deleted", "channel": "C01PLAT01",
     "deleted_ts": "1760452800.000250", "ts": "1760784200.000620",
     "event_ts": "1760784200.000620"},
]
(sandbox / "ws_trigger.json").write_text(json.dumps(
    [{"event": e} for e in events]))
print("TRIGGER-ARMED")
PY

# Live frames flow over the persistent socket; give the pipeline ~15 s.
sleep 15

# The live message (post-edit text) is searchable.
"${D[@]}" click "Search"; sleep 2
"${D[@]}" settext "Search… e.g." "soak-test"; sleep 4
"${D[@]}" text "soak-test" \
  && qa_results.sh add "16.live-edit-indexed" pass "message_changed reflected in search" \
  || qa_results.sh add "16.live-edit-indexed" fail "edit not indexed"
"${D[@]}" settext "Search… e.g." "Tacos"; sleep 4
if "${D[@]}" text "Tacos at noon" 2>/dev/null; then
  qa_results.sh add "16.deletion-removed" fail "deleted message still searchable"
else
  qa_results.sh add "16.deletion-removed" pass "deleted message removed from index"
fi
"$SYS_PY" "$PYDRIVE" dumpframe | grep -q "soak-test" \
  && QA=true || QA=false
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(any(r['protocol']=='slack-ws' and 'reaction_added' in r.get('check','') for r in log))")" == True ]] \
  && qa_results.sh add "16.reaction-received" pass "reaction_added frame received" \
  || qa_results.sh add "16.reaction-received" fail "no reaction frame logged"

"$PYVENV" "$SNAP" "$SHOTS/16_live_websocket_update.png" :97
qa_results.sh scan-applog
echo "16-DONE"
