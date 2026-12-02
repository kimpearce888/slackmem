#!/bin/bash
# SlackMem E2E QA sandbox environment (sourced on the HOST side before
# the dbus session starts; see in_session.sh for the in-session half).
REPO=/tmp/my-project/slackmem
TOOLCHAIN_ROOT=/tmp/my-project/.toolchain
S=$TOOLCHAIN_ROOT/gtk-sysroot
SANDBOX=$REPO/qa_artifacts/sandbox
SHOTS=$REPO/qa_artifacts/screenshots
MOCKS=$REPO/qa_artifacts/mocks
SYS_PY=$S/usr/bin/python3
PYDRIVE=$MOCKS/atspi_drive.py
PYVENV=/home/z/.venv/bin/python3
SNAP=/home/z/my-project/scripts/snap.py

mkdir -p "$SANDBOX"/{config,data,cache,home,run} "$SHOTS"
export XDG_CONFIG_HOME=$SANDBOX/config
export XDG_DATA_HOME=$SANDBOX/data
export XDG_CACHE_HOME=$SANDBOX/cache
export HOME=$SANDBOX/home
export XDG_RUNTIME_DIR=$SANDBOX/run
chmod 700 "$XDG_RUNTIME_DIR" 2>/dev/null || true
export DISPLAY=:97
export GDK_BACKEND=x11 GSK_RENDERER=cairo
export GTK_A11Y=atspi NO_AT_BRIDGE=0

# App endpoints (the mock suite) + QA seeds. Token VALUES deliberately
# avoid the real token prefixes (secret-scan hygiene).
export SLACKMEM_SLACK_API_BASE=http://127.0.0.1:18081
export SLACKMEM_SLACK_WS_BASE=ws://127.0.0.1:18082
export SLACKMEM_SLACK_WORKSPACE_ID=T08ACME99
export SLACKMEM_SLACK_XOXC=qa-web-token-1
export SLACKMEM_SLACK_XOXD=qa-web-cookie-1
export SLACKMEM_EMBEDDER=deterministic

export XDG_DATA_DIRS=$S/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}
export PYTHONPATH=$S/usr/lib/python3/dist-packages
export GI_TYPELIB_PATH=$S/usr/lib/x86_64-linux-gnu/girepository-1.0:$S/usr/lib/girepository-1.0
export PATH=$MOCKS:$S/usr/bin:/home/z/my-project/scripts:$PATH
