#!/usr/bin/env bash
# QA scenario 20 — the shipped AppImage boots standalone to the main
# window (FUSE unavailable -> APPIMAGE_EXTRACT_AND_RUN is exported).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
APPIMAGE=$(ls /tmp/my-project/slackmem/dist/SlackMem-*-x86_64.AppImage 2>/dev/null | head -1)
if [[ -z "$APPIMAGE" ]]; then
  qa_results.sh add "20.appimage-present" fail "no AppImage in dist/"
  exit 1
fi
qa_results.sh add "20.appimage-present" pass "$(basename "$APPIMAGE")"

# in_session honours QA_APP_BIN; set it for THIS scenario via re-exec.
export QA_APP_BIN="$APPIMAGE"
"$SYS_PY" "$PYDRIVE" text "SlackMem" >/dev/null 2>&1 \
  && qa_results.sh add "20.appimage-window" pass "AppImage main window up" \
  || qa_results.sh add "20.appimage-window" fail "no window from AppImage"
"$SYS_PY" "$PYDRIVE" dumpframe | grep -qE "push button\|(Inbox|Search|Ask)" \
  && qa_results.sh add "20.appimage-nav" pass "nav present inside AppImage" \
  || qa_results.sh add "20.appimage-nav" fail "nav missing"

"$PYVENV" "$SNAP" "$SHOTS/20_appimage_smoke_launch.png" :97
qa_results.sh scan-applog
echo "20-DONE"
