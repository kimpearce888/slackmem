#!/usr/bin/env bash
# QA diag — which window does the driver's xdotool "^SlackMem$" search
# pick when the Preferences dialog is open, and where does (794,680)
# actually land? Ground truth for the clickxy recalibration.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5

echo "=== all visible SlackMem windows:"
for wid in $(xdotool search --onlyvisible --name "^SlackMem$" 2>/dev/null); do
  eval "$(xdotool getwindowgeometry --shell "$wid" 2>/dev/null)"
  echo "wid=$wid X=$X Y=$Y W=$WIDTH H=$HEIGHT"
done
echo "=== click (794,680) then screenshot:"
"${D[@]}" clickxy 794 680; sleep 2
"$PYVENV" "$SNAP" "$SHOTS/diag_click_landing.png" :97
echo "0m-DONE"
