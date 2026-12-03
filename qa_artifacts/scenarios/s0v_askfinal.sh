#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Ask"; sleep 2
if "${D[@]}" text "Nothing indexed"; then echo "BANNER=present"; else echo "BANNER=absent"; fi
"${D[@]}" typeat 660 176 "What did we decide about budgets?"; sleep 0.5
"$PYVENV" "$SNAP" /tmp/u11_ask.png :97
"${D[@]}" clickxy 1033 176; sleep 7
"$PYVENV" "$SNAP" /tmp/u12_after.png :97
python3 -c "
import json
log=json.load(open('$SANDBOX/protocol_log.json'))
print('LAST', [(r['protocol'],r['check']) for r in log[-6:]])"
echo 0V-DONE
