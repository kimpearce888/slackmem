#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Ask"; sleep 2
"${D[@]}" typeat 660 176 "What did we decide about budgets?"; sleep 0.5
"$PYVENV" "$SNAP" /tmp/u15_typed176.png :97
"${D[@]}" clickxy 1033 176; sleep 7
"$PYVENV" "$SNAP" /tmp/u16_sent176.png :97
python3 -c "
import json
log=json.load(open('$SANDBOX/protocol_log.json'))
print('unsloth:', [(r['check']) for r in log if r['protocol']=='unsloth' and 'chat' in r['check'].lower() or 'POST' in r['check']])"
echo 0Y-DONE
