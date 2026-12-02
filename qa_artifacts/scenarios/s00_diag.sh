source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh
echo "=== app.log tail:"; tail -5 "$SANDBOX/app.log"
echo "=== registryd:"; cat /tmp/registryd.log 2>/dev/null | head -3
echo "=== windows:"; xdotool search --name "." getwindowname %@ 2>/dev/null | head -5
echo "=== a11y children:"; "$SYS_PY" - <<'PY'
import gi, time
gi.require_version("Atspi","2.0")
from gi.repository import Atspi
root = Atspi.get_desktop(0)
print("desktop children:", root.get_child_count())
for i in range(root.get_child_count()):
    app = root.get_child_at_index(i)
    print("app:", app.get_name(), "children:", app.get_child_count())
PY

echo "=== dumpframe:"
"$SYS_PY" "$PYDRIVE" dumpframe 2>/dev/null | head -80
