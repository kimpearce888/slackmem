#!/usr/bin/env bash
# QA scenario 06 — Slack Sync tab: local cache import + channel list +
# bot mute + sync speed. The backfill supervisor is alive against the
# mock, so channels populate within ~25 s of boot.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# A realistic Slack desktop cache in the sandbox HOME.
python3 "$MOCKS/make_cache_fixture.py" "$HOME" || true

"${D[@]}" click "Preferences"; sleep 2
"${D[@]}" click "Slack Sync"; sleep 1.5

# Import button must be ENABLED now (the cache handle is wired).
"${D[@]}" clickvis "Import"; sleep 8
# P1-9e: the importer waits up to 45s for the real workspace on a fresh
# install, so the summary can land past one 30s poll — retry once.
"${D[@]}" text "Imported" || "${D[@]}" text "Imported"; \
qa_results_ran() { :; }
if "${D[@]}" text "Imported"; then
  qa_results.sh add "06.cache-import" pass "local cache import ran"
else
  qa_results.sh add "06.cache-import" fail "import produced no summary"
fi

# Workspace + channels from the mock backfill.
"${D[@]}" text "Workspace" >/dev/null 2>&1
"${D[@]}" text "eng-platform" \
  && qa_results.sh add "06.channels" pass "eng-platform discovered" \
  || qa_results.sh add "06.channels" fail "eng-platform missing"
"${D[@]}" text "incidents" >/dev/null 2>&1 \
  && qa_results.sh add "06.channels-multi" pass "incidents channel present" \
  || qa_results.sh add "06.channels-multi" fail "incidents missing"

# Mute bot channels + sync speed combo.
"${D[@]}" clickvis "Mute"; sleep 1
"${D[@]}" text "Mute Bot Channels" \
  && qa_results.sh add "06.mute-row" pass "mute row present" \
  || qa_results.sh add "06.mute-row" fail "mute row missing"
"${D[@]}" combo "Sync Speed" "gentle"; sleep 1
"${D[@]}" text "gentle" \
  && qa_results.sh add "06.sync-speed" pass "sync speed selectable" \
  || qa_results.sh add "06.sync-speed" fail "sync speed combo failed"

[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(any(r['protocol']=='slack-api' and 'conversations.list' in r.get('detail','') for r in log))")" == True ]] \
  && qa_results.sh add "06.backfill-protocol" pass "mock served conversations.list" \
  || qa_results.sh add "06.backfill-protocol" fail "no conversations.list hit"

"$PYVENV" "$SNAP" "$SHOTS/06_settings_slack_sync.png" :97
qa_results.sh scan-applog
echo "06-DONE"
