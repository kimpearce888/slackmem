#!/usr/bin/env bash
# QA diag v5 — GDK_DEBUG traces + loaded libgtk path + socket identities.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
sleep 2
APP_PID=$(pgrep -x slackmem | head -1)
echo "=== loaded libgtk:"
grep -oE "/[^ ]*libgtk-4[^ ]*" /proc/$APP_PID/maps 2>/dev/null | sort -u | head -3
echo "=== app socket identities:"
for ino in $(for f in /proc/$APP_PID/fd/*; do readlink "$f" 2>/dev/null; done | grep -oE "socket:\[[0-9]+\]" | grep -oE "[0-9]+" | sort -u); do
  echo -n "inode $ino -> "
  ss -xp 2>/dev/null | grep "inode:$ino" | grep -oE "X11-unix/[A-Za-z0-9]+|dbus|bus|[0-9.]+:[0-9]+" | head -1 || echo "unknown"
  echo
done | head -8
echo "=== gdk debug from app.log:"
grep -iE "gdk|GDK|display|backend" "$SANDBOX/app.log" | grep -v slackmem:: | head -8
echo "=== XDIAG5-DONE"
