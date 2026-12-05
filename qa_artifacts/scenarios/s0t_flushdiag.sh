#!/usr/bin/env bash
# QA diag s0t — flush-chain probe: launch the app from the stage exactly
# like relaunch_app does, verify what its real cmdline/comm are, SIGTERM
# it by name, and confirm (a) the process dies, (b) config.toml gets
# rewritten (mtime moves). Answers why spin_attempt's pkill no-ops.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh

DISPLAY=:97 GSK_RENDERER=cairo GDK_BACKEND=x11 APPIMAGE_EXTRACT_AND_RUN=1 \
  /tmp/qa_stage/usr/bin/slackmem >> "$SANDBOX/app.log" 2>&1 &
sleep 12
WID=$(xdotool search --onlyvisible --name "^SlackMem$" 2>/dev/null | head -1)
echo "WID=$WID"
PID=$(pgrep -x slackmem | head -1)
echo "PID=$PID cmdline=$(tr '\0' ' ' < /proc/$PID/cmdline 2>/dev/null | cut -c1-80)"
echo "comm=$(cat /proc/$PID/comm 2>/dev/null)"
MT0=$(stat -c %Y "$SANDBOX/config/slackmem/config.toml" 2>/dev/null)
pkill -TERM slackmem; sleep 5
pgrep -x slackmem >/dev/null && echo STILL-ALIVE || echo DEAD-AFTER-TERM
MT1=$(stat -c %Y "$SANDBOX/config/slackmem/config.toml" 2>/dev/null)
echo "mtime before=$MT0 after=$MT1"
grep -E "request_timeout" "$SANDBOX/config/slackmem/config.toml" | cut -c1-40
echo "0t-DONE"
