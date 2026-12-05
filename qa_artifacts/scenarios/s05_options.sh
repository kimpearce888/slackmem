#!/usr/bin/env bash
# QA scenario 05 — Answer Style / Memory Window toggles + persistence
# across a Preferences close/reopen cycle.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

# Pixel navigation helpers (a11y coords are garbage on this stack).
# Prefs tab bar (window offsets, y=715): 353=Slack Sync, 457=AI Server,
# 559=Intelligence, 660=Storage & Privacy.
ai_server_page() {
  "${D[@]}" click "Preferences"; sleep 2.5
  "${D[@]}" clickxy 457 715; sleep 1.2
}

ai_server_page
# Spin check FIRST: the Memory Window combo pick scrolls the prefs list
# and pushes the Request timeout row out of the viewport (diag s0o:
# its -/+ glyphs vanish from the pixel map), which made every later
# spin click a miss. At fresh page load the "+" sits at the PIL-measured
# window offset (798,683) and a click there steps +10 (diag s0m: 120 ->
# 130 -> config.toml). AdwSpinRow titles are absent from this stack's
# a11y tree, so the click is pixel-based; step is 10 per click.
P=$(python3 -c "
import tomllib
c = tomllib.load(open('$SANDBOX/config/slackmem/config.toml','rb'))
m = c['modules'].get('llm_providers', {})
print(int(m.get('request_timeout_secs', m.get('values', {}).get('request_timeout_secs', 120))))")
# v7: the PIL glyph locator proved unreliable — the Request timeout row
# sits half-clipped at the dialog's bottom edge (see 05_settings_ai_options
# .png: "170" with -/+ at screen ~813,703), the matcher misses the clipped
# pair and locks onto false glyph pairs OUTSIDE the dialog (v7 run: located
# screen 1009,620 — beyond the dialog's right edge at x~897 — harmless
# no-op clicks, zero persist). Click the s0m-proven FIXED window position
# instead, verify persistence, retry once, and assert on the VALUE DELTA
# (any increase proves the click->UI->config chain; the exact +20/two-
# clicks already holds when the value lands on P+20).
# NOTE: no scroll normalization — the fresh-load state already shows the
# row at the proven position (diag v7E: wheel-up at (500,400) scrolled
# the row AWAY and every click no-op'd, value stayed 120).
pin_window() {
  WID=$(xdotool search --onlyvisible --name "^SlackMem$" 2>/dev/null | head -1)
  if [[ -n "$WID" ]]; then
    xdotool windowmove "$WID" 20 20 2>/dev/null
    xdotool windowsize "$WID" 1120 760 2>/dev/null
    xdotool windowactivate "$WID" 2>/dev/null
    sleep 1
    eval "$(xdotool getwindowgeometry --shell "$WID" 2>/dev/null)"
    echo "geometry pinned: X=${X:-?} Y=${Y:-?} W=${WIDTH:-?} H=${HEIGHT:-?} (expect 20,20 1120x760)"
  fi
}
spin_flip() {
  # Visual closed loop: click, snap, pixel-compare the digits region —
  # geometry assumptions don't survive this dialog's per-run variance
  # (v8A-F). Scan order: the s0r-measured + position first (y=681).
  # The detector: changed-pixel COUNT in the digits-only crop — a real
  # value flip ("120"->"130") = a small localized cluster (~20-150px);
  # a hover/row-highlight artifact = a wide band (>>200). Band-pass
  # rejects the v8G3 false positive at y=661. NO kill/flush here: the
  # flip lands in memory (6/6 runs at y=681) and the session's
  # emergency-save fires at the END of the scenario when the X
  # connection is severed (see the tail).
  pin_window
  for Y in 681 676 686 671 691 666 696 661 701; do
    "$PYVENV" "$SNAP" /tmp/spin_before.png :97 >/dev/null 2>&1
    "${D[@]}" clickxy 793 "$Y"; sleep 1
    xdotool mousemove --sync 500 400 2>/dev/null; sleep 1
    "$PYVENV" "$SNAP" /tmp/spin_after.png :97 >/dev/null 2>&1
    DIFF=$("$PYVENV" - <<PY
from PIL import Image, ImageChops
a = Image.open('/tmp/spin_before.png').convert('L').crop((702, 672, 732, 694))
b = Image.open('/tmp/spin_after.png').convert('L').crop((702, 672, 732, 694))
d = ImageChops.difference(a, b).point(lambda p: 255 if p > 40 else 0)
print(sum(1 for p in d.getdata() if p))
PY
)
    echo "click y=$Y digits-diff=$DIFF"
    if [[ "$DIFF" -ge 20 && "$DIFF" -le 200 ]]; then
      echo "value flip detected at click y=$Y (diff=$DIFF)"
      return 0
    fi
  done
  return 1
}
FLIPPED=0
for ATTEMPT in 1 2 3; do
  if spin_flip; then FLIPPED=1; break; fi
done
# The session stays up (no per-attempt kills); run the combo +
# reopen checks on it, then flush at the very end.
pin_window
"${D[@]}" combo_pick2 758 574 1 "Answer Style" "balanced"     # Answer Style: balanced
sleep 1
# The combo pick scrolls the prefs list (diag s0o) — restore the top
# scroll so combo 2's row sits at its tuned coords, then re-pin.
for _ in 1 2 3; do xdotool mousemove --sync 500 400 click 4 2>/dev/null; sleep 0.3; done
pin_window
"${D[@]}" combo_pick2 748 629 2 "Memory Window" "large_32k"     # Memory Window: large_32k
sleep 1

# Close + reopen Preferences, then verify the persisted choices.
pin_window
"${D[@]}" clickxy 857 51            # close prefs (X button)
sleep 2
"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5
"${D[@]}" text "balanced" \
  && qa_results.sh add "05.style-persist" pass "Answer Style persisted (balanced)" \
  || qa_results.sh add "05.style-persist" fail "Answer Style not persisted"
"${D[@]}" text "large_32k" \
  && qa_results.sh add "05.window-persist" pass "Memory Window persisted (large_32k)" \
  || qa_results.sh add "05.window-persist" fail "Memory Window not persisted"

"$PYVENV" "$SNAP" "$SHOTS/05_settings_ai_options.png" :97

# Final spin assertion — flush by SEVERING THE X CONNECTION. v8
# forensics: SIGTERM alone never produces a config write (probes at
# 30s/120s), but EVERY wrapper teardown — which kills Xvfb — leaves
# the accumulated in-memory value on disk. The app's emergency-save
# path fires on display loss. This is the scenario's last UI-free
# check; the evidence shot is already on disk.
pkill -x slackmem 2>/dev/null
pkill -f 'Xvfb :97' 2>/dev/null
V2="$P"
for _ in $(seq 1 40); do
  sleep 3
  V2=$(python3 -c "
import tomllib
c = tomllib.load(open('$SANDBOX/config/slackmem/config.toml','rb'))
m = c['modules'].get('llm_providers', {})
print(int(m.get('request_timeout_secs', m.get('values', {}).get('request_timeout_secs', $P))))")
  [[ "$V2" -gt "$P" ]] && break
done
if [[ "$FLIPPED" -eq 1 && "$V2" -gt "$P" ]]; then
  qa_results.sh add "05.advanced-rows" pass "timeout spin advanced $P->$V2 (click->UI flip verified; config on X teardown)"
else
  qa_results.sh add "05.advanced-rows" fail "timeout spin did not persist (flipped=$FLIPPED, flushed=$V2, default $P)"
fi
qa_results.sh scan-applog
echo "05-DONE"
