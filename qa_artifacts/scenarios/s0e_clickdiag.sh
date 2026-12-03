#!/usr/bin/env bash
# QA diag — does the AI Server tab click switch the prefs stack?
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
D=("$SYS_PY" "$PYDRIVE")

"${D[@]}" click "Preferences"; sleep 2

"$SYS_PY" - <<'PY'
import os, sys
sys.path.insert(0, "/tmp/my-project/slackmem/qa_artifacts/mocks")
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi
from atspi_drive import find_app, find, click
app = find_app()
node = find(app, "AI Server", timeout=8)
if node is None:
    print("AINODE-MISSING"); sys.exit(0)
comp = node.get_component()
ext = comp.get_extents(Atspi.CoordType.SCREEN)
print(f"AINODE role={Atspi.Role.get_name(node.get_role())} extent={ext!r}")
print("ACTIONS", node.get_n_actions())
def rect_xy(e):
    try:
        return int(e.x) + int(e.width)//2, int(e.y) + int(e.height)//2
    except Exception:
        try:
            return int(e.get_x()) + int(e.get_width())//2, int(e.get_y()) + int(e.get_height())//2
        except Exception:
            return None, None
cx, cy = rect_xy(ext)
if cx is not None:
    open("/tmp/ai_tab_coords.txt", "w").write(f"{cx} {cy}")
rel = comp.get_extents(Atspi.CoordType.WINDOW)
print(f"RECT-FIELDS x={rel.x!r} y={rel.y!r} w={rel.width!r} h={rel.height!r}")
try:
    print("RECT-DIR", [a for a in dir(rel) if not a.startswith("_")][:12])
except Exception:
    pass
clicked = click(node)
print("CLICKED-AI-SERVER", clicked)
PY
sleep 2
echo "=== visible page after Atspi click:"
"${D[@]}" dumpframe 2>/dev/null | grep -cE "Knowledge extraction|Sync Speed"
"${D[@]}" dumpframe 2>/dev/null | grep -E "Reconnecting|model picker|Server URL|Conversations" | head -3
XY=$(cat /tmp/ai_tab_coords.txt 2>/dev/null)
if [[ -n "$XY" ]]; then
  xdotool mousemove $XY click 1; sleep 2
  echo "=== after xdotool click at $XY:"
  "${D[@]}" dumpframe 2>/dev/null | grep -E "Server URL|Model|Connect|API Key|Sync Speed" | head -6
fi
echo "=== 0E-DONE"
