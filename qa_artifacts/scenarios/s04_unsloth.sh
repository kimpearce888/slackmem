#!/usr/bin/env bash
# QA scenario 04 — AI Server → Unsloth Studio (Bearer + enable_tools:false).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# Pixel navigation helpers (a11y coords are garbage on this stack).
# Prefs tab bar (window offsets, y=715): 353=Slack Sync, 457=AI Server,
# 559=Intelligence, 660=Storage & Privacy.
ai_server_page() {
  "${D[@]}" click "Preferences"; sleep 2.5
  "${D[@]}" clickxy 457 715; sleep 1.2
}

ai_server_page
"${D[@]}" combo_pick2 724 165 3 "Server App" "Unsloth Studio"     # Unsloth Studio
sleep 1

# The API key row must be REQUIRED for this preset.
"${D[@]}" text "Required" \
  && qa_results.sh add "04.apikey-required" pass "API Key marked required" \
  || qa_results.sh add "04.apikey-required" fail "API Key row not required"
"${D[@]}" typeat 332 275 "sk-unsloth-test"
sleep 0.5
"${D[@]}" true  # URL seeded in config
sleep 0.5
"${D[@]}" clickvis "Connect"
sleep 6

"${D[@]}" text "models ·" \
  && qa_results.sh add "04.unsloth-connect" pass "connected + models loaded" \
  || qa_results.sh add "04.unsloth-connect" fail "unsloth connect failed"
# Drive a real chat through Ask so the provider POSTs to the mock:
# the enable_tools:false gate is a chat-payload protocol check.
"${D[@]}" click "Ask"; sleep 2
# Entries expose no Text/EditableText interface on this bridge, so fill
# via pixel typeat; the entry Y depends on the no-index banner.
# The no-index banner label is invisible to a11y; it is always present
# until a full Slack sync completes, so use the banner layout coords.
QY=206
"${D[@]}" typeat 660 $QY "What did we decide about budgets?"; sleep 0.5
"${D[@]}" clickxy 1033 $QY; sleep 6
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(any(r['protocol']=='unsloth' and r['check']=='enable_tools:false enforced' and r['ok'] for r in log))")" == True ]] \
  && qa_results.sh add "04.unsloth-enable-tools" pass "enable_tools:false verified at protocol level" \
  || qa_results.sh add "04.unsloth-enable-tools" fail "enable_tools gate not exercised"
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(not any(r.get('check')=='HARD-VIOLATION' for r in log))")" == True ]] \
  && qa_results.sh add "04.no-violations" pass "zero hard protocol violations" \
  || qa_results.sh add "04.no-violations" fail "HARD-VIOLATION in protocol log"

"$PYVENV" "$SNAP" "$SHOTS/04_settings_ai_unsloth.png" :97
echo "04-DONE"
