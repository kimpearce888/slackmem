#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
"${D[@]}" clickxy 794 680; sleep 2
"$PYVENV" "$SNAP" /tmp/u10_spin.png :97
grep -E "request_timeout" "$SANDBOX/config/slackmem/config.toml" || echo "NO-TIMEOUT-KEY"
echo 0S-DONE
