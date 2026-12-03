#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" combo_pick 724 165 2; sleep 1
"$PYVENV" "$SNAP" /tmp/t1_after_combo.png :97
"${D[@]}" typeat 378 229 "http://127.0.0.1:18083"; sleep 0.5
"$PYVENV" "$SNAP" /tmp/t2_after_url.png :97
"${D[@]}" clickxy 767 440; sleep 6
"$PYVENV" "$SNAP" /tmp/t3_after_connect.png :97
grep -c ollama "$SANDBOX/protocol_log.json" 2>/dev/null || echo 0
echo TRACE-DONE
