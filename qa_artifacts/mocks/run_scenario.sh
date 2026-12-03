#!/bin/bash
# One-call scenario runner (the sandbox kills processes between calls, so
# the whole virtual session lives and dies inside this invocation).
#   run_scenario.sh <scenario-script> [--no-llm] [--fresh] [--appbin PATH]
set -euo pipefail
source /home/z/my-project/scripts/slackmem_env.sh
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh

SCENARIO=$1; shift
FLAGS=""; APPBIN=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-llm) FLAGS="$FLAGS --no-llm"; shift;;
    --fresh) FLAGS="$FLAGS --fresh"; shift;;
    --appbin) APPBIN=$2; shift 2;;
  esac
done
[[ -n "$APPBIN" ]] && export QA_APP_BIN="$APPBIN"

# Per-scenario pre-boot hook: <scenario>.preboot.sh runs on the host
# before the session (e.g. flip config knobs the app reads at boot).
PREBOOT="${SCENARIO%.sh}.preboot.sh"
[[ -f "$PREBOOT" ]] && bash "$PREBOOT"

# Screenshot toolchain bootstrap.
"$PYVENV" -c "import Xlib" 2>/dev/null || "$PYVENV" -m pip install -q python-xlib

Xvfb :97 -screen 0 1440x900x24 -nolisten tcp >/dev/null 2>&1 &
XVFB=$!; sleep 1.5
openbox >/dev/null 2>&1 &
OB=$!; sleep 1

set +e
dbus-run-session -- bash "$MOCKS/in_session.sh" $FLAGS "$SCENARIO"
RC=$?
set -e

kill "$OB" "$XVFB" 2>/dev/null || true
exit "$RC"
