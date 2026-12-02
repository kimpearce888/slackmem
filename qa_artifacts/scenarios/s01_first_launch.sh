#!/bin/bash
# QA scenario 01 — first launch of the installed slackmem binary.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
SHOT=$SHOTS/01_first_launch.png

"$PYVENV" "$SNAP" "$SHOT" :97 || { qa_results.sh add 01 fail screenshot; exit 1; }

# Sidebar navigation pages + bottom status card must exist in the a11y tree.
"$SYS_PY" "$PYDRIVE" text "Status" \
  && qa_results.sh add "01.status-card" pass "sidebar Status card visible" \
  || qa_results.sh add "01.status-card" fail "no Status card"

PAGES=$("$SYS_PY" "$PYDRIVE" dumpframe | grep -cE "^(list item|push button|page tab)\|(Inbox|Timelines|Ask|Search)$")
if [[ $PAGES -ge 4 ]]; then
  qa_results.sh add "01.nav-pages" pass "Inbox/Timelines/Ask/Search in nav ($PAGES)"
else
  qa_results.sh add "01.nav-pages" fail "nav pages found=$PAGES"
fi

"$SYS_PY" "$PYDRIVE" text "SlackMem" \
  && qa_results.sh add "01.window-title" pass "SlackMem window up" \
  || qa_results.sh add "01.window-title" fail "window title missing"

qa_results.sh scan-applog
echo "01-DONE"
