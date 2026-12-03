#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Ask"; sleep 2
"${D[@]}" typeat 660 206 "What did we decide about budgets?"; sleep 0.5
"${D[@]}" clickxy 1033 206; sleep 7
"$PYVENV" "$SNAP" /tmp/u14_seeded_ask.png :97
python3 -c "
import json
log=json.load(open('$SANDBOX/protocol_log.json'))
print('unsloth:', [(r['check']) for r in log if r['protocol']=='unsloth'])"
echo 0X-DONE
