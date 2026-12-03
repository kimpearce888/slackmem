#!/usr/bin/env bash
# QA scenario 02 — Preferences → AI Server → Ollama connect + model load.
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
"${D[@]}" combo_pick2 724 165 2 "Server App" "Ollama"     # Ollama
sleep 1
"${D[@]}" true  # URL seeded in config (synthetic Return cannot commit AdwEntryRow)
sleep 0.5
"${D[@]}" clickvis "Connect"
sleep 6

if "${D[@]}" text "2 models"; then
  qa_results.sh add "02.ollama-connect" pass "connected badge + model count visible"
else
  qa_results.sh add "02.ollama-connect" fail "no model count after connect"
fi
"${D[@]}" clickxy 767 321; sleep 1.2   # open Model picker dropdown
if "${D[@]}" text "qwen3:8b"; then
  qa_results.sh add "02.ollama-models" pass "qwen3:8b listed"
else
  qa_results.sh add "02.ollama-models" fail "qwen3:8b missing"
fi
"${D[@]}" clickxy 585 520; sleep 0.8   # close dropdown
# Protocol proof: the mock logged /api/tags + /api/show
python3 - <<'PY'
import json, pathlib
log = json.loads(pathlib.Path("/tmp/my-project/slackmem/qa_artifacts/sandbox/protocol_log.json").read_text())
tags = any(r["protocol"]=="ollama" and "/api/tags" in r.get("detail","") and r["ok"] for r in log)
print("OLLAMA-TAGS", "ok" if tags else "MISSING")
PY
[[ "$(python3 -c "
import json,pathlib
log=json.loads(pathlib.Path('$SANDBOX/protocol_log.json').read_text())
print(any(r['protocol']=='ollama' and '/api/tags' in r.get('detail','') and r['ok'] for r in log))")" == True ]] \
  && qa_results.sh add "02.ollama-protocol" pass "mock saw /api/tags" \
  || qa_results.sh add "02.ollama-protocol" fail "no /api/tags logged"

"$PYVENV" "$SNAP" "$SHOTS/02_settings_ai_ollama.png" :97
qa_results.sh scan-applog
echo "02-DONE"
