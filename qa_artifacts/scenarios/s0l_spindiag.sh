#!/usr/bin/env bash
# QA diag — is the AdwSpinRow's inner spinbutton exposed in the a11y tree
# (role spin button / editable text)? If yes, s05 sets the timeout via
# set_text instead of stale pixel offsets.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5   # AI Server tab (still valid)

echo "=== spin/entry-ish nodes on AI Server page:"
"${D[@]}" dumpframe 2>/dev/null | grep -iE "spin|entry|text box|170|Request timeout|Increment|Decrement" | head -12 | cut -c1-76
echo "=== buttons after the Generation header:"
"${D[@]}" dumpframe 2>/dev/null | grep -nE "button" | tail -14 | cut -c1-76

"$PYVENV" "$SNAP" "$SHOTS/diag_spin_a11y.png" :97
echo "0l-DONE"
