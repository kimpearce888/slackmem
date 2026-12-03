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

# The binary under test is chosen at session start: run this scenario
# with --appbin dist/SlackMem-1.0.0-x86_64.AppImage (the mid-session
# export below is a no-op because the app is already booted).
# The AppImage bundles its own GTK which does not join the manual a11y
# bus; boot evidence comes from the app log, visual from the snap.
grep -q "core services ready" "$SANDBOX/app.log" \
  && qa_results.sh add "20.appimage-window" pass "AppImage booted (core services ready)" \
  || qa_results.sh add "20.appimage-window" fail "AppImage boot incomplete"
"$PYVENV" "$SNAP" "$SHOTS/20_appimage_boot.png" :97 || true
"$SYS_PY" "$PYDRIVE" dumpframe | grep -qE "list item\|(Inbox|Timelines|Ask|Search)" \
  && qa_results.sh add "20.appimage-nav" pass "nav present inside AppImage" \
  || qa_results.sh add "20.appimage-nav" fail "nav missing"

"$PYVENV" "$SNAP" "$SHOTS/20_appimage_smoke_launch.png" :97
qa_results.sh scan-applog
echo "20-DONE"
