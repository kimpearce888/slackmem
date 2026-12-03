#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
ss -tln 2>/dev/null | grep -E "1808[0-9]" || echo "NO MOCK PORTS LISTENING"
curl -s -m 3 http://127.0.0.1:18083/api/tags | head -c 120; echo
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" combo_pick2 724 165 2 "Server App" "Ollama"
"${D[@]}" typeat 378 229 "http://127.0.0.1:18083"; sleep 0.5
"${D[@]}" clickxy 767 385; sleep 6
"$PYVENV" "$SNAP" /tmp/u3_connect385.png :97
python3 -c "
import json
log=json.load(open('$SANDBOX/protocol_log.json'))
print('PROTO', len([r for r in log if r['protocol']=='ollama']))"
echo 0K-DONE
