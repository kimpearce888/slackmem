#!/usr/bin/env bash
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")
pgrep -c openbox && echo "openbox UP" || echo "openbox DOWN"
xdotool search --onlyvisible --name "SlackMem" | while read w; do
  xdotool getwindowgeometry --shell $w | tr '\n' ' '; echo "win=$w"
done
"${D[@]}" click "Preferences"; echo "prefs click rc=$?"
sleep 2.5
"${D[@]}" dumpframe 2>/dev/null | grep -cE "Workspace Status|Server App|Sync Speed"
xdotool search --onlyvisible --name "SlackMem" | while read w; do
  xdotool getwindowgeometry --shell $w | tr '\n' ' '; echo "win=$w"
done
echo 0I-DONE
