#!/usr/bin/env bash
# QA diag — what does the AI Server prefs page expose for the spins?
# Looking for: role "spin button" nodes (AdwSpinRow's inner GtkSpinButton),
# their a11y Value (current/min/max) and extents — the disambiguation
# basis for a row-correct + click (the PIL glyph locator hits the wrong
# row's + when adjacent rows both show +/- pairs).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5
"$SYS_PY" "$PYDRIVE" dumpframe 2>/dev/null | grep -iE "spin|timeout|concurrent|request" | head -14 | cut -c1-84
echo "0q-DONE"
