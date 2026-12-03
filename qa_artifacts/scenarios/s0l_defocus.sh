#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" combo_pick2 724 165 2 "Server App" "Ollama"
"${D[@]}" typeat 378 229 "http://127.0.0.1:18083"
"${D[@]}" clickxy 585 520; sleep 1.5   # neutral: commit the URL row
grep -n "18083" "$SANDBOX/config/config.toml" 2>/dev/null | head -2 || echo "config has no 18083"
"${D[@]}" clickxy 767 385; sleep 6
"$PYVENV" "$SNAP" /tmp/u4_defocus.png :97
python3 -c "
import json
log=json.load(open('$SANDBOX/protocol_log.json'))
print('PROTO', len([r for r in log if r['protocol']=='ollama']))"
echo 0L-DONE
