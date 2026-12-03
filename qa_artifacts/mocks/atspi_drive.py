#!/usr/bin/env python3
"""AT-SPI GUI driver for SlackMem E2E QA (Phase 7).

Human-style interaction through the accessibility tree: find widgets by
visible name/role, click via ATK actions (mouse-event fallback), type
into entries, press keys, and dump trees for debugging.

Run with the sysroot python3 (pygobject/pyatspi from the GTK sysroot)
inside the dbus-run-session where the app lives.

Usage patterns (CLI, for scenario scripts):
  atspi_drive.py dump                       -- print the whole tree
  atspi_drive.py dumpframe                  -- compact name/role list
  atspi_drive.py click "Sign In"            -- click by accessible name
  atspi_drive.py clickrole push button "Connect"
  atspi_drive.py settext "Search…" "query"  -- fill an entry by name
  atspi_drive.py key Return                 -- press a key
  atspi_drive.py text "Some visible text"   -- assert a text exists
"""
import re
import subprocess
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


# ---------------------------------------------------------------------------
def desktop():
    try:
        return Atspi.get_desktop(0)
    except Exception as error:
        raise SystemExit(f"A11Y-BUS-UNAVAILABLE: {error}")


def n_children(node):
    try:
        return node.get_child_count()
    except Exception:
        try:
            return node.get_n_children()
        except Exception:
            return 0


def child_at(node, index):
    try:
        return node.get_child_at_index(index)
    except Exception:
        return None


def find_app(timeout=30.0, name_fragments=("slackmem", "SlackMem")):
    deadline = time.time() + timeout
    while time.time() < deadline:
        root = desktop()
        for i in range(n_children(root)):
            app = child_at(root, i)
            if app is None:
                continue
            name = app.get_name() or ""
            if any(fragment.lower() in name.lower()
                   for fragment in name_fragments):
                return app
        time.sleep(0.5)
    raise SystemExit("APP-NOT-FOUND on the accessibility bus")


def walk(node, depth=0, out=None):
    if out is None:
        out = []
    name = node.get_name() or ""
    role = node.get_role_name()
    out.append((depth, role, name, node))
    for _ in range(n_children(node)):
        child = child_at(node, _)
        if child is not None:
            walk(child, depth + 1, out)
    return out


def find(app_or_node, name=None, role=None, contains=False, timeout=10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        for _depth, node_role, node_name, node in walk(app_or_node):
            if role and node_role != role:
                continue
            if name is None:
                return node
            if contains:
                if name.lower() in (node_name or "").lower():
                    return node
            elif (node_name or "") == name:
                return node
        time.sleep(0.4)
    return None


def find_any_text(app, fragment, timeout=20.0):
    """Assert any accessible node's text/name contains fragment."""
    deadline = time.time() + timeout
    fragment_lower = fragment.lower()
    while time.time() < deadline:
        for _depth, _role, node_name, node in walk(app):
            if fragment_lower in (node_name or "").lower():
                return node
            if node.get_role() == Atspi.Role.TEXT:
                try:
                    contents = node.get_text_contents() or ""
                except Exception:
                    contents = ""
                if fragment_lower in contents.lower():
                    return node
        time.sleep(0.5)
    return None


def node_text(node, max_len=400):
    try:
        return node.get_text(0, max_len, {})
    except Exception:
        return ""


def _frame_name(node):
    """Name of the top-level frame ancestor (== X window title)."""
    current = node
    while current is not None:
        try:
            if current.get_role() == Atspi.Role.FRAME:
                return current.get_name() or ""
        except Exception:
            return ""
        current = current.get_parent()
    return ""


def _window_origin(title):
    """X origin of the visible window whose title matches, via xdotool."""
    if not title:
        return None
    try:
        out = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name",
             "^" + re.escape(title) + "$"],
            capture_output=True, text=True, timeout=5,
        ).stdout.split()
        for wid in out:
            geo = subprocess.run(
                ["xdotool", "getwindowgeometry", "--shell", wid],
                capture_output=True, text=True, timeout=5,
            ).stdout
            vals = dict(line.split("=", 1) for line in geo.strip().splitlines()
                        if "=" in line)
            return int(vals["X"]), int(vals["Y"])
    except Exception:
        pass
    return None


def _mouse_click_via_window(node):
    """SCREEN extents from this registry come out garbage on Xvfb, so
    build absolute coords as X window origin + WINDOW-relative extents."""
    component = node.get_component()
    if component is None:
        return False
    rel = component.get_extents(Atspi.CoordType.WINDOW)
    origin = _window_origin(_frame_name(node))
    if origin is None:
        return False
    x = origin[0] + int(rel.x) + int(rel.width) // 2
    y = origin[1] + int(rel.y) + int(rel.height) // 2
    if not (0 <= x <= 4000 and 0 <= y <= 3000):
        return False
    subprocess.run(["xdotool", "mousemove", str(x), str(y), "click", "1"],
                   capture_output=True, timeout=5)
    return True


def click(node, fallback_mouse=True):
    actions = node.get_n_actions()
    for index in range(actions):
        try:
            if node.do_action(index):
                return True
        except Exception:
            continue
    if fallback_mouse:
        try:
            if _mouse_click_via_window(node):
                return True
        except Exception:
            pass
        component = node.get_component()
        if component:
            extents = component.get_extents(Atspi.CoordType.SCREEN)
            x = extents.x + extents.width // 2
            y = extents.y + extents.height // 2
            Atspi.generate_mouse_event(x, y, "b1p")
            Atspi.generate_mouse_event(x, y, "b1r")
            return True
    return False


def _editable(node):
    try:
        node.query_editable_text()
        return True
    except Exception:
        return False


def set_text(node, value):
    try:
        editable = node.query_editable_text()
        if editable.set_text_contents(value):
            return True
    except Exception:
        pass
    try:
        text = node.query_text()
        text.set_contents(value)
        return True
    except Exception:
        return False


def press_key(keystring):
    Atspi.generate_keyboard_event(0, keystring,
                                  Atspi.KeyboardEventType.KEY_SYM)
    return True


def select_combo(node, choice_label):
    """AdwComboRow/GtkDropDown: click the row, then the choice button."""
    click(node)
    time.sleep(0.6)
    app = node
    while app.get_parent() is not None:
        app = app.get_parent()
    choice = find(app, choice_label, role="push button", timeout=4.0)
    if choice is not None:
        click(choice)
        return True
    choice = find(app, choice_label, contains=True, timeout=2.0)
    if choice is not None:
        click(choice)
        return True
    return False


def toggle_switch(node, want=True):
    """Click an AdwSwitchRow until its switch matches `want`."""
    # The row's switch child exposes 'check box'/'toggle' role.
    for _depth, role, _name, child in walk(node):
        if role in ("check box", "toggle button"):
            state = child.get_state(Atspi.StateType.CHECKED)
            if bool(state) != want:
                click(child)
                time.sleep(0.4)
            return True
    click(node)
    return True


# ---------------------------------------------------------------------------
def main():
    cmd = sys.argv[1]
    app = find_app(timeout=float(
        sys.argv[-1]) if sys.argv[-1].replace(".", "").isdigit() else 25.0)
    if cmd == "dump":
        for depth, role, name, _node in walk(app):
            print(f"{'  '*depth}{role}: {name!r}")
    elif cmd == "clickxy":
        # Pixel-precise click: app-window origin (via xdotool) + offsets.
        # The a11y boxed-rect API returns garbage on this stack, so all
        # prefs-dialog targeting goes through measured window offsets.
        dx, dy = int(sys.argv[2]), int(sys.argv[3])
        wid = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^SlackMem$"],
            capture_output=True, text=True, timeout=5).stdout.split()
        if not wid:
            print("CLICKXY-NO-WINDOW"); sys.exit(1)
        geo = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", wid[0]],
            capture_output=True, text=True, timeout=5).stdout
        vals = dict(line.split("=", 1) for line in geo.strip().splitlines()
                    if "=" in line)
        subprocess.run(["xdotool", "mousemove",
                        str(int(vals["X"]) + dx),
                        str(int(vals["Y"]) + dy), "click", "1"],
                       capture_output=True, timeout=5)
        print(f"CLICKXY {int(vals['X'])+dx},{int(vals['Y'])+dy}")
        sys.exit(0)
    elif cmd == "clickxy":
        # Pixel-precise click: app-window origin (via xdotool) + offsets.
        # The a11y boxed-rect API returns garbage on this stack, so all
        # prefs-dialog targeting goes through measured window offsets.
        dx, dy = int(sys.argv[2]), int(sys.argv[3])
        wid = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^SlackMem$"],
            capture_output=True, text=True, timeout=5).stdout.split()
        if not wid:
            print("CLICKXY-NO-WINDOW"); sys.exit(1)
        geo = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", wid[0]],
            capture_output=True, text=True, timeout=5).stdout
        vals = dict(line.split("=", 1) for line in geo.strip().splitlines()
                    if "=" in line)
        subprocess.run(["xdotool", "mousemove",
                        str(int(vals["X"]) + dx),
                        str(int(vals["Y"]) + dy), "click", "1"],
                       capture_output=True, timeout=5)
        print(f"CLICKXY {int(vals['X'])+dx},{int(vals['Y'])+dy}")
        sys.exit(0)
    elif cmd == "typeat":
        # Click the entry at window offset, select-all, type, Enter.
        dx, dy = int(sys.argv[2]), int(sys.argv[3])
        text = sys.argv[4]
        wid = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^SlackMem$"],
            capture_output=True, text=True, timeout=5).stdout.split()
        if not wid:
            print("TYPEAT-NO-WINDOW"); sys.exit(1)
        geo = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", wid[0]],
            capture_output=True, text=True, timeout=5).stdout
        vals = dict(line.split("=", 1) for line in geo.strip().splitlines()
                    if "=" in line)
        X, Y = int(vals["X"]) + dx, int(vals["Y"]) + dy
        subprocess.run(["xdotool", "mousemove", str(X), str(Y), "click", "1"],
                       capture_output=True, timeout=5)
        time.sleep(0.4)
        subprocess.run(["xdotool", "key", "ctrl+a"],
                       capture_output=True, timeout=5)
        subprocess.run(["xdotool", "type", "--delay", "30", text],
                       capture_output=True, timeout=10)
        time.sleep(0.3)
        subprocess.run(["xdotool", "key", "Return"],
                       capture_output=True, timeout=5)
        print(f"TYPEAT {X},{Y} ok")
        sys.exit(0)
    elif cmd == "combo_pick":
        # AdwComboRow popup: click the row, then item i of the popup that
        # opens below it (measured: first item row_y+46, spacing 37px).
        rx, ry, idx = int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
        wid = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^SlackMem$"],
            capture_output=True, text=True, timeout=5).stdout.split()
        if not wid:
            print("COMBO-NO-WINDOW"); sys.exit(1)
        geo = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", wid[0]],
            capture_output=True, text=True, timeout=5).stdout
        vals = dict(line.split("=", 1) for line in geo.strip().splitlines()
                    if "=" in line)
        X, Y = int(vals["X"]), int(vals["Y"])
        def _click(dx, dy):
            subprocess.run(["xdotool", "mousemove", str(X+dx), str(Y+dy),
                            "click", "1"], capture_output=True, timeout=5)
        _click(rx, ry)
        time.sleep(0.9)
        _click(rx + 90, ry + 46 + 37 * idx)
        time.sleep(0.6)
        print(f"COMBO-PICK row={rx},{ry} idx={idx}")
        sys.exit(0)
    elif cmd == "clickvis":
        # a11y click restricted to VISIBLE/SHOWING nodes: the tree holds
        # duplicates (e.g. the no-provider placeholder Connect button),
        # and blind find() would do_action the hidden one — a silent noop.
        name = sys.argv[2]
        nth = int(sys.argv[3]) if len(sys.argv) > 4 else 0
        app = find_app(timeout=8.0)
        matches = []
        if app is None:
            print('CLICKVIS no-app'); sys.exit(1)
        matches = []
        for _depth, role, node_name, node in walk(app):
            if node_name != name:
                continue
            try:
                ss = node.get_state_set()
                if ss.contains(Atspi.StateType.SHOWING) and ss.contains(Atspi.StateType.VISIBLE):
                    matches.append(node)
            except Exception:
                continue
        if nth >= len(matches):
            print(f"CLICKVIS {name!r} visible-matches={len(matches)} MISS")
            sys.exit(1)
        node = matches[nth]
        done = False
        for i in range(node.get_n_actions()):
            try:
                if node.do_action(i):
                    done = True
                    break
            except Exception:
                continue
        print(f"CLICKVIS {name!r} nth={nth}/{len(matches)} "
              f"{'OK' if done else 'NO-ACTION'}")
        sys.exit(0 if done else 2)
    elif cmd == "combo_pick2":
        # combo_pick with a11y verification: after picking, walk the tree
        # for a label named `expected`; retry up to 3 times (popup timing).
        rx, ry, idx = int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
        anchor = sys.argv[5]   # combo row title, e.g. "Server App"
        expected = sys.argv[6]
        wid = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^SlackMem$"],
            capture_output=True, text=True, timeout=5).stdout.split()
        if not wid:
            print("COMBO2-NO-WINDOW"); sys.exit(1)
        geo = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", wid[0]],
            capture_output=True, text=True, timeout=5).stdout
        vals = dict(line.split("=", 1) for line in geo.strip().splitlines()
                    if "=" in line)
        X, Y = int(vals["X"]), int(vals["Y"])
        def _click(dx, dy):
            subprocess.run(["xdotool", "mousemove", str(X+dx), str(Y+dy),
                            "click", "1"], capture_output=True, timeout=5)
        def _selected():
            # Exact-name match over the whole app: the combo row renders
            # its selected value as a label named exactly like the item.
            # (The no-provider subtitle is a long sentence, never an
            # exact match, so it cannot false-positive.)
            app = find_app(timeout=4.0)
            if app is None:
                return False
            for _depth, _role, name, _node in walk(app):
                if name == expected:
                    return True
            return False
        ok = _selected()  # may already be selected
        for attempt in range(3):
            if ok:
                break
            _click(585, 300)   # neutral point closes any stray popup
            time.sleep(0.5)
            _click(rx, ry)
            time.sleep(1.3)
            _click(rx + 90, ry + 46 + 37 * idx)
            time.sleep(1.0)
            ok = _selected()
        print(f"COMBO2 row={rx},{ry} idx={idx} "
              f"expected={expected!r} {'OK' if ok else 'FAIL'}")
        sys.exit(0 if ok else 2)
    elif cmd == "wheely":
        # Scroll the page under (dx,dy) by N wheel clicks (5=down,4=up).
        dx, dy, n, down = (int(sys.argv[2]), int(sys.argv[3]),
                           int(sys.argv[4]), sys.argv[5] == "down")
        wid = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^SlackMem$"],
            capture_output=True, text=True, timeout=5).stdout.split()
        if not wid:
            print("WHEEL-NO-WINDOW"); sys.exit(1)
        geo = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", wid[0]],
            capture_output=True, text=True, timeout=5).stdout
        vals = dict(line.split("=", 1) for line in geo.strip().splitlines()
                    if "=" in line)
        X, Y = int(vals["X"]) + dx, int(vals["Y"]) + dy
        subprocess.run(["xdotool", "mousemove", str(X), str(Y)],
                       capture_output=True, timeout=5)
        button = 5 if down else 4
        for _ in range(n):
            subprocess.run(["xdotool", "click", str(button)],
                           capture_output=True, timeout=5)
            time.sleep(0.15)
        print(f"WHEELY {X},{Y} n={n} down={down}")
        sys.exit(0)
    elif cmd == "dumpframe":
        seen = set()
        for depth, role, name, _node in walk(app):
            line = f"{role}|{name}"
            if line not in seen:
                seen.add(line)
                print(line)
    elif cmd == "click":
        name = sys.argv[2]
        node = find(app, name, contains=True, timeout=25.0) or \
            find(app, name, role="push button", timeout=5.0)
        if node is None:
            raise SystemExit(f"NOT-FOUND: {name}")
        ok = click(node)
        print("CLICKED" if ok else "CLICK-FAILED", name)
    elif cmd == "settext":
        name, value = sys.argv[2], sys.argv[3]
        node = find(app, name, contains=True, timeout=25.0)
        if node is None:
            raise SystemExit(f"NOT-FOUND: {name}")
        # The EntryRow's editable text child carries the entry role.
        target = node
        for _depth, role, _n, child in walk(node):
            if role == "text" and child.get_role() == Atspi.Role.TEXT:
                target = child
                break
        if not set_text(target, value):
            raise SystemExit(f"SETTEXT-FAILED: {name}")
        print("SETTEXT-OK", name, "=", value[:60])
    elif cmd == "settext_nth":
        # Fill the nth editable entry on screen (Ask page entries are
        # nameless on this stack, so name-based lookup cannot find them).
        nth = int(sys.argv[2])
        value = sys.argv[3]
        entries = []
        for _depth, role, _n, node in walk(app):
            if role in ("entry", "text") and _editable(node):
                entries.append(node)
        if nth >= len(entries):
            print(f"SETTEXT-NTH only={len(entries)} MISS")
            sys.exit(1)
        if not set_text(entries[nth], value):
            print("SETTEXT-NTH FAILED"); sys.exit(2)
        print("SETTEXT-NTH ok nth", nth, "=", value[:50])
    elif cmd == "edump":
        # debug: role names + interface availability for candidate inputs
        for _depth, role, name, node in walk(app):
            if role in ("entry", "text", "search box", "password text"):
                try:
                    node.query_editable_text(); ed = "ED"
                except Exception:
                    ed = "--"
                try:
                    node.query_text(); tx = "TX"
                except Exception:
                    tx = "--"
                print(f"EDUMP role={role} name={name[:30]!r} {ed}{tx}")
        print("EDUMP-DONE")
    elif cmd == "spin":
        name, value = sys.argv[2], sys.argv[3]
        node = find(app, name, contains=True, timeout=25.0)
        if node is None:
            raise SystemExit(f"NOT-FOUND: {name}")
        target = node
        for _depth, _role, _n, child in walk(node):
            if child.get_role() == Atspi.Role.TEXT:
                target = child
                break
        set_text(target, value)
        press_key("Return")
        print("SPIN", name, value)
    elif cmd == "clickat":
        x, y = int(sys.argv[2]), int(sys.argv[3])
        Atspi.generate_mouse_event(x, y, "b1p")
        Atspi.generate_mouse_event(x, y, "b1r")
        print("CLICKAT", x, y)
    elif cmd == "key":
        press_key(sys.argv[2])
        print("KEY", sys.argv[2])
    elif cmd == "text":
        fragment = sys.argv[2]
        node = find_any_text(app, fragment, timeout=30.0)
        if node is None:
            raise SystemExit(f"TEXT-NOT-FOUND: {fragment}")
        print("TEXT-FOUND", fragment[:60])
    elif cmd == "combo":
        row_name, choice = sys.argv[2], sys.argv[3]
        node = find(app, row_name, contains=True, timeout=25.0)
        if node is None:
            raise SystemExit(f"NOT-FOUND: {row_name}")
        ok = select_combo(node, choice)
        print("COMBO-SET" if ok else "COMBO-FAILED", row_name, choice)
    elif cmd == "switch":
        row_name, want = sys.argv[2], sys.argv[3] == "on"
        node = find(app, row_name, contains=True, timeout=25.0)
        if node is None:
            raise SystemExit(f"NOT-FOUND: {row_name}")
        toggle_switch(node, want)
        print("SWITCH", row_name, want)
    else:
        raise SystemExit(f"unknown command {cmd}")


if __name__ == "__main__":
    main()
