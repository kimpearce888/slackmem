#!/usr/bin/env bash
# QA scenario 08 — Storage & Privacy: usage breakdown, encrypted backup
# export, search-index rebuild.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" clickxy 660 715; sleep 2   # a11y tab click hits hidden dup

"${D[@]}" text "Database:" \
  && qa_results.sh add "08.disk-usage" pass "live usage breakdown visible" \
  || qa_results.sh add "08.disk-usage" fail "no usage breakdown"
"${D[@]}" text "Vector index:" >/dev/null 2>&1 \
  && qa_results.sh add "08.vector-row" pass "vectors.usearch row present" \
  || qa_results.sh add "08.vector-row" fail "vector index row missing"

"${D[@]}" click "Export encrypted backup"; sleep 8
"${D[@]}" text "Backup written" \
  && qa_results.sh add "08.backup-export" pass "encrypted backup written" \
  || qa_results.sh add "08.backup-export" fail "backup status missing"
ls "$XDG_DATA_HOME"/slackmem/backups/*.enc >/dev/null 2>&1 \
  && qa_results.sh add "08.backup-file" pass "archive on disk" \
  || qa_results.sh add "08.backup-file" fail "no .enc archive found"

"${D[@]}" click "Rebuild search index"; sleep 6
"${D[@]}" text "Search index rebuilt" \
  && qa_results.sh add "08.index-rebuild" pass "FTS rebuild reported" \
  || qa_results.sh add "08.index-rebuild" fail "rebuild status missing"

"$PYVENV" "$SNAP" "$SHOTS/08_settings_storage_privacy.png" :97
qa_results.sh scan-applog
echo "08-DONE"
