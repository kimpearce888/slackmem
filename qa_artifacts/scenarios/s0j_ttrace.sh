#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" combo_pick2 724 165 2 "Server App" "Ollama"
"${D[@]}" typeat 378 229 "http://127.0.0.1:18083"; sleep 0.5
"$PYVENV" "$SNAP" /tmp/u1_url.png :97
"${D[@]}" clickxy 767 440; sleep 6
"$PYVENV" "$SNAP" /tmp/u2_connect.png :97
python3 -c "
import json
log=json.load(open('$SANDBOX/protocol_log.json'))
print('PROTO', len([r for r in log if r['protocol']=='ollama']))"
echo 0J-DONE
