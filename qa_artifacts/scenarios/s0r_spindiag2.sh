#!/usr/bin/env bash
# QA diag s0r — live-locate the +/- glyph pairs in the prefs dialog's
# right-edge column, print their screen coords, click the BOTTOM-most
# pair's +, and let the exit flush reveal which config key moved
# (request_timeout_secs vs request_concurrency) — the row-identity +
# live-coordinates answer for the s05 spin assertion.
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2.5
"${D[@]}" clickxy 457 715; sleep 1.5
# Pin (same as s05).
WID=$(xdotool search --onlyvisible --name "^SlackMem$" 2>/dev/null | head -1)
xdotool windowmove "$WID" 20 20 2>/dev/null
xdotool windowsize "$WID" 1120 760 2>/dev/null
xdotool windowactivate "$WID" 2>/dev/null
sleep 1
SHOT=/tmp/s0r_spin.png
"$PYVENV" "$SNAP" "$SHOT" :97 >/dev/null 2>&1
# Scan the +/- column: screen x in [760,830], y in [500,760]; find dark
# glyph clusters (the +/- strokes) on the light dialog background.
python3 - "$SHOT" <<'PY'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("L")
w, h = im.size
px = im.load()
rows = []
for y in range(500, min(760, h)):
    dark = sum(1 for x in range(760, min(830, w)) if px[x, y] < 120)
    if dark >= 3:
        rows.append((y, dark))
# Cluster consecutive y lines into glyph bands.
bands = []
for y, d in rows:
    if bands and y - bands[-1][1] <= 2:
        bands[-1][1] = y
    else:
        bands.append([y, y])
print("GLYPH-BANDS (screen y):", bands)
PY
echo "0r-DONE"
