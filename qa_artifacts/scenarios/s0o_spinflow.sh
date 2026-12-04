#!/usr/bin/env bash
# QA diag — replicate s05's EXACT flow (tab -> two combos -> Escape ->
# two spin clicks) with a screenshot after each phase, to find where the
# spin click diverges from the s0m ground truth (which worked).
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5
"$PYVENV" "$SNAP" "$SHOTS/diag_s0o_1_tab.png" :97

"${D[@]}" combo_pick2 758 574 1 "Answer Style" "balanced"; sleep 1
"$PYVENV" "$SNAP" "$SHOTS/diag_s0o_2_combo1.png" :97

"${D[@]}" combo_pick2 748 629 2 "Memory Window" "large_32k"; sleep 1
"$PYVENV" "$SNAP" "$SHOTS/diag_s0o_3_combo2.png" :97

"${D[@]}" key Escape; sleep 1
"${D[@]}" clickxy 798 683; sleep 2
"${D[@]}" clickxy 798 683; sleep 2
"$PYVENV" "$SNAP" "$SHOTS/diag_s0o_4_afterclicks.png" :97

grep -E "request_timeout" "$SANDBOX/config/slackmem/config.toml" | head -1
echo "0o-DONE"
