#!/usr/bin/env bash
# Runtime clean-env verification (rootless): launch both shipped payloads on
# a headless X server with brand-new XDG directories, no dev tooling in the
# environment, and check first-run initialization + window appearance.
# Also records a demo video of the AppImage first launch (docs/media).
# Usage: scripts/verify_runtime.sh [--record]
set -euo pipefail
cd "$(dirname "$0")/.."

APP=$(ls dist/SlackMem-*-x86_64.AppImage | head -1)
DEBPAYLOAD=/tmp/verify_rel/root/usr/bin/slackmem
REC=0; [[ "${1:-}" == "--record" ]] && REC=1

# Xvfb display 98, openbox WM (window mapping needs a WM)
pkill -f "Xvfb :98" 2>/dev/null || true
Xvfb :98 -screen 0 1280x800x24 -nolisten tcp >/tmp/xvfb98.log 2>&1 &
sleep 1
openbox --display :98 >/tmp/openbox98.log 2>&1 &
sleep 1
export DISPLAY=:98 GSK_RENDERER=cairo GDK_BACKEND=x11

# Brand-new user state, minimal env: fresh XDG dirs, PATH stripped of the
# dev toolchain (the payloads must not depend on anything dev-side).
RT=/tmp/verify_rt && rm -rf "$RT" && mkdir -p "$RT/home" "$RT/xdg" "$RT/cache" "$RT/state"
export XDG_CONFIG_HOME="$RT/xdg" XDG_DATA_HOME="$RT/state" XDG_CACHE_HOME="$RT/cache"

first_run_checks() {
    local label="$1" cfgdir="$RT/xdg/slackmem"
    for i in $(seq 1 30); do
        xdotool search --onlyvisible --name '^SlackMem$' >/dev/null 2>&1 && break
        sleep 1
    done
    if xdotool search --onlyvisible --name '^SlackMem$' >/dev/null 2>&1; then
        echo "   [$label] window mapped OK"
    else
        echo "   [$label] FAIL: no window"; return 1
    fi
    sleep 2
    if [[ -f "$cfgdir/config.toml" ]]; then
        echo "   [$label] first-run init OK (config.toml created)"
    else
        echo "   [$label] FAIL: config.toml not created"; return 1
    fi
}

echo "== [A] deb payload runtime (no wrapper, no AppImage tooling)"
[[ -x "$DEBPAYLOAD" ]] || { echo "   run scripts/verify_release.sh first"; exit 1; }
# DEP_LIB_DIRS simulates the apt-installed dependency set for hosts where
# rootless apt install is unavailable (e.g. QA sandboxes). Empty on normal
# systems where libadwaita-1-0 etc. come from the distro archive; the
# rooted install/upgrade/uninstall lifecycle runs in CI workflows.
DEP_LIB_DIRS="${DEP_LIB_DIRS:-}"
LDENV=(); [[ -n "$DEP_LIB_DIRS" ]] && LDENV=(LD_LIBRARY_PATH="$DEP_LIB_DIRS")
dbus-run-session -- env -i DISPLAY="$DISPLAY" GSK_RENDERER="$GSK_RENDERER" \
    GDK_BACKEND="$GDK_BACKEND" XDG_CONFIG_HOME="$XDG_CONFIG_HOME" \
    XDG_DATA_HOME="$XDG_DATA_HOME" XDG_CACHE_HOME="$XDG_CACHE_HOME" \
    HOME="$RT/home" PATH=/usr/bin:/bin "${LDENV[@]}" \
    "$DEBPAYLOAD" >"$RT/deb_app.log" 2>&1 &
DEB_PID=$!
first_run_checks deb || { kill $DEB_PID 2>/dev/null || true; exit 1; }
# Whitelisted GTK internal assertions (same set as the QA applog gate):
# gtk_list_box_row_grab_focus 'box != NULL' / gtk_widget_measure 'assumption'
# fire inside GTK on first drawer map under accessibility probing; src/ has
# no such call sites (verified in E2E_QA_REPORT.md v10).
WL="gtk_list_box_row_grab_focus|gtk_widget_measure"
if grep -qiE "panic|GLib-GObject-CRITICAL" "$RT/deb_app.log" \
   || grep -iE "Gtk-CRITICAL" "$RT/deb_app.log" | grep -qvE "$WL"; then
    echo "   FAIL: criticals in deb runtime log"
    grep -iE "panic|CRITICAL" "$RT/deb_app.log" | grep -vE "$WL" | head -3
    exit 1
fi
kill $DEB_PID 2>/dev/null || true
pkill -f verify_rel/root/usr/bin/slackmem 2>/dev/null || true; sleep 2

echo "== [B] AppImage runtime$( [[ $REC -eq 1 ]] && echo ' (+ demo recording)')"
rm -rf "$RT/xdg" "$RT/state" "$RT/cache" && mkdir -p "$RT/xdg" "$RT/state" "$RT/cache"
chmod +x "$APP"
if [[ $REC -eq 1 ]]; then
    mkdir -p docs/media
    ffmpeg -y -f x11grab -video_size 1280x800 -framerate 12 -i :98 \
        -t 20 -c:v libx264 -preset veryfast -crf 30 -pix_fmt yuv420p \
        docs/media/demo-first-launch.mp4 >/tmp/ffmpeg_demo.log 2>&1 &
    FFPID=$!
fi
dbus-run-session -- env -i DISPLAY="$DISPLAY" GSK_RENDERER="$GSK_RENDERER" \
    GDK_BACKEND="$GDK_BACKEND" XDG_CONFIG_HOME="$XDG_CONFIG_HOME" \
    XDG_DATA_HOME="$XDG_DATA_HOME" XDG_CACHE_HOME="$XDG_CACHE_HOME" \
    HOME="$RT/home" PATH=/usr/bin:/bin APPIMAGE_EXTRACT_AND_RUN=1 \
    "$APP" >"$RT/app_app.log" 2>&1 &
APP_PID=$!
first_run_checks appimage || { kill $APP_PID 2>/dev/null || true; exit 1; }
WL2="gtk_list_box_row_grab_focus|gtk_widget_measure"
if grep -qiE "panic|GLib-GObject-CRITICAL" "$RT/app_app.log" \
   || grep -iE "Gtk-CRITICAL" "$RT/app_app.log" | grep -qvE "$WL2"; then
    echo "   FAIL: criticals in AppImage runtime log"
    grep -iE "panic|CRITICAL" "$RT/app_app.log" | grep -vE "$WL2" | head -3
    exit 1
fi
sleep 3
kill $APP_PID 2>/dev/null || true
if [[ $REC -eq 1 ]]; then
    sleep 12; kill $FFPID 2>/dev/null || true
    ls -la docs/media/demo-first-launch.mp4 | awk '{print "   demo video:", $5, "bytes"}'
fi
pkill -f "Xvfb :98" 2>/dev/null || true
echo "== RUNTIME VERIFICATION PASSED =="
