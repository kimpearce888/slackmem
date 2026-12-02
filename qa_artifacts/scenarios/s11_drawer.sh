#!/usr/bin/env bash
# QA scenario 11 — Thread Inspector Drawer: resolved mentions, no raw
# <@U…> ids, deep links.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Search"; sleep 2
"${D[@]}" settext "Search… e.g." "ENG-402"; sleep 4
"${D[@]}" click "Inspect thread"; sleep 3

"${D[@]}" text "Thread Inspector" \
  && qa_results.sh add "11.drawer-opens" pass "drawer slides over" \
  || qa_results.sh add "11.drawer-opens" fail "drawer not visible"
"${D[@]}" text "kenji.tanaka" \
  && qa_results.sh add "11.mentions-resolved" pass "@mentions resolved" \
  || qa_results.sh add "11.mentions-resolved" fail "mentions not resolved"
if "$SYS_PY" "$PYDRIVE" dumpframe | grep -q "<@U"; then
  qa_results.sh add "11.no-raw-ids" fail "raw <@U…> leaked into the drawer"
else
  qa_results.sh add "11.no-raw-ids" pass "no raw user ids rendered"
fi
"${D[@]}" text "Open in Slack" \
  && qa_results.sh add "11.slack-deeplink" pass "Open in Slack button present" \
  || qa_results.sh add "11.slack-deeplink" fail "no slack deep link"

"$PYVENV" "$SNAP" "$SHOTS/11_thread_inspector_drawer.png" :97
qa_results.sh scan-applog
echo "11-DONE"
