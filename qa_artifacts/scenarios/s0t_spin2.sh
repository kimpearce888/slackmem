#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.2
B=$(grep -oE "request_timeout_secs = [0-9]+" "$SANDBOX/config/slackmem/config.toml" | grep -oE "[0-9]+")
"${D[@]}" clickxy 794 680; sleep 2.5
A=$(grep -oE "request_timeout_secs = [0-9]+" "$SANDBOX/config/slackmem/config.toml" | grep -oE "[0-9]+")
echo "SPIN-DELTA before=$B after=$A"
echo 0T-DONE
