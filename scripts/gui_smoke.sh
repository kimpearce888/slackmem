#!/usr/bin/env bash
# GUI smoke test (PSD 7 "Linux Desktop Smoke Test" harness entry point).
#
# Boots the full application — core services, module registry and the
# Relm4/Libadwaita shell — under a virtual X display, shows the window and
# auto-quits after SLACKMEM_GUI_SMOKE_SECS (default: 2) seconds via the
# shell's smoke hook. Exit code 0 proves GTK initialization, window
# assembly and clean module shutdown on a real GDK backend.
#
# Requirements: Xvfb on PATH (or an existing DISPLAY), the `slackmem`
# binary built (`cargo build`).
set -euo pipefail

cd "$(dirname "$0")/.."

if [[ -z "${DISPLAY:-}" ]]; then
    if ! command -v Xvfb >/dev/null 2>&1; then
        echo "FAIL: no DISPLAY and no Xvfb available for the GUI smoke test." >&2
        exit 3
    fi
    echo "Starting Xvfb :99 ..."
    Xvfb :99 -screen 0 1280x800x24 >/dev/null 2>&1 &
    XVFB_PID=$!
    trap 'kill "$XVFB_PID" 2>/dev/null || true' EXIT
    export DISPLAY=:99
    sleep 1
fi

SECONDS_TO_RUN="${SLACKMEM_GUI_SMOKE_SECS:-2}"
BIN="target/debug/slackmem"
[[ -x "$BIN" ]] || BIN="target/release/slackmem"

# Isolated XDG profile for smoke runs: the app must never pollute the
# developer's real ~/.config / ~/.local, and this sandbox's home-directory
# overlay serves inconsistent file contents across processes (P2-01
# debugging found cross-process keyfile reads differing from shell reads).
# Project-relative dirs sit on a consistent mount.
SMOKE_PROFILE="$PWD/.smoke-profile"
export XDG_CONFIG_HOME="$SMOKE_PROFILE/config"
export XDG_DATA_HOME="$SMOKE_PROFILE/data"
# Each smoke validates the FIRST-BOOT experience against a pristine profile
# (deterministic on any host, including ephemeral CI sandboxes whose
# filesystems may serve inconsistent content across processes — P2-01
# debugging artifact). Persistent-state behavior is covered by the unit
# suite (keyfile mirror, migration idempotency, wrong-key rejection).
rm -rf "$SMOKE_PROFILE"
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME"

echo "Running GUI smoke test (auto-quit after ${SECONDS_TO_RUN}s) ..."
GDK_BACKEND="${GDK_BACKEND:-x11}" SLACKMEM_GUI_SMOKE_SECS="$SECONDS_TO_RUN" \
    "$BIN" "$@"
STATUS=$?

if [[ $STATUS -eq 0 ]]; then
    echo "GUI smoke test PASSED."
else
    echo "GUI smoke test FAILED (exit $STATUS)." >&2
fi
exit "$STATUS"
