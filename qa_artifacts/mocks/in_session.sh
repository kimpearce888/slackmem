#!/bin/bash
# Runs INSIDE the dbus session: keyring + idle mock + mock servers + the
# app, then hands control to the scenario script. Usage:
#   in_session.sh [--no-llm] [--fresh] <scenario-script>
source /home/z/my-project/scripts/slackmem_env.sh
source /tmp/my-project/slackmem/qa_artifacts/mocks/qa_env.sh

NO_LLM=0
while [[ "${1:-}" == --* ]]; do
  case "$1" in
    --no-llm) NO_LLM=1; shift;;
    --fresh) rm -rf "$XDG_CONFIG_HOME"/slackmem "$XDG_DATA_HOME"/slackmem; shift;;
  esac
done
SCENARIO=$1
rm -f "$SANDBOX/ws_trigger.json" "$SANDBOX/stop_llm.flag"

# 1. Keyring so secrets persist across in-session app relaunches.
echo -n "qa" | timeout 5 "$S/usr/bin/gnome-keyring-daemon" --unlock \
    --replace --components=secrets >/tmp/gk.env 2>/dev/null || true
sleep 1.5
while IFS= read -r line; do export "$line"; done < /tmp/gk.env 2>/dev/null || true
# Wait until the daemon actually owns org.freedesktop.secrets (claim can lag).
for _ in $(seq 1 20); do
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets 2>/dev/null \
        | grep -q true && break
    sleep 0.5
done

# 1b. Seed the Unsloth Bearer: UI typing cannot commit an AdwEntryRow
# apply (synthetic Return), so scenarios pre-seed the Secret Service.
SEED_BIN="$REPO/target/release/examples/seed_secret"
if [[ -x "$SEED_BIN" ]]; then
    "$SEED_BIN" llm_api_key:unsloth_studio sk-unsloth-test >/dev/null 2>&1 || true
fi

# 1c. Ensure the workspaces row exists: the import path never calls
# upsert_workspace (QA-found bug), which gates Ask forever.
SEED_WS="$REPO/target/release/examples/seed_workspace"
if [[ -x "$SEED_WS" ]]; then
    (cd "$REPO" && "$SEED_WS") > "$SANDBOX/seed_ws.log" 2>&1 || true
fi

# 1d. Seed the LLM provider preset: a --fresh sandbox recreates a
# default config with no llm_providers section, so the extraction worker
# finds no provider ("no LLM provider connected") and every inbox/
# timeline scenario starves. active_preset=unsloth_studio + the mock
# endpoint mirror the persistent sandbox's working configuration.
CONFIG_TOML="$XDG_CONFIG_HOME/slackmem/config.toml"
mkdir -p "$XDG_CONFIG_HOME/slackmem"
if ! grep -q "active_preset" "$CONFIG_TOML" 2>/dev/null; then
    {
        echo ""
        echo '[modules."llm_providers"]'
        echo 'active_preset = "unsloth_studio"'
        echo ""
        echo '[modules."llm_providers.unsloth_studio"]'
        echo 'base_url = "http://127.0.0.1:18085"'
        echo ""
        echo '[modules."llm_providers.ollama"]'
        echo 'base_url = "http://127.0.0.1:18083"'
        echo ""
        echo '[modules."llm_providers.lm_studio"]'
        echo 'base_url = "http://127.0.0.1:18084"'
    } >> "$CONFIG_TOML"
fi

# 2. Accessibility bus, fully manual: the sysroot's bus-launcher binary
#    hardcodes a compile-time conf prefix that does not exist on this
#    host, so we run the bus + registryd ourselves and publish the
#    address through AT_SPI_BUS_ADDRESS.
A11Y_CONF="$S/usr/share/defaults/at-spi2/accessibility.conf"
A11Y_ADDR=$("$S/usr/bin/dbus-daemon" --config-file "$A11Y_CONF" \
    --print-address --fork --nopidfile 2>/dev/null)
export AT_SPI_BUS_ADDRESS="$A11Y_ADDR"
AT_SPI_BUS_ADDRESS="$A11Y_ADDR" \
    "$S/usr/libexec/at-spi2-registryd" >/tmp/registryd.log 2>&1 &
sleep 1

# 2b. ScreenSaver idle mock (the PSD idle gate reads 3600s -> scans run).
"$SYS_PY" "$MOCKS/idle_dbus_mock.py" >/tmp/idle_mock.log 2>&1 &
sleep 1

# 3. Mock server suite.
MOCK_FLAGS="--slack --ws"
[[ $NO_LLM -eq 0 ]] && MOCK_FLAGS="$MOCK_FLAGS --ollama --lmstudio --unsloth"
"$PYVENV" "$MOCKS/mock_servers.py" $MOCK_FLAGS >/tmp/mocks.log 2>&1 &
sleep 1.5

# 4. The app (INSTALLED binary by default; QA_APP_BIN overrides).
#    Xvfb has no GLX, so GTK4's default GL/NGL renderer never presents to
#    the framebuffer: screenshots come out 100% black. Force the cairo
#    renderer so the scene is rasterized in software.
export GSK_RENDERER=cairo
export GDK_BACKEND=x11
APP_BIN=${QA_APP_BIN:-/tmp/qa_stage/usr/bin/slackmem}
APPIMAGE_EXTRACT_AND_RUN=1 "$APP_BIN" >"$SANDBOX/app.log" 2>&1 &
APP_PID=$!

# Wait for the main window, then pin it to a known geometry. The GUI
# shell only launches AFTER core services are ready (~25-35s under the
# mock stack), so the gate must outlast service init, or every early
# screenshot is a bare black Xvfb root.
for _ in $(seq 1 150); do
  xdotool search --onlyvisible --name "^SlackMem" >/dev/null 2>&1 && break
  sleep 0.5
done
sleep 2
WID=$(xdotool search --onlyvisible --name "^SlackMem" 2>/dev/null | head -1 || true)
if [[ -n "${WID:-}" ]]; then
  xdotool windowmove "$WID" 20 20 2>/dev/null || true
  xdotool windowsize "$WID" 1120 760 2>/dev/null || true
  xdotool windowactivate "$WID" 2>/dev/null || true
fi
sleep 1.5

# 4b. A11y readiness gate: GTK registers on the at-spi bus noticeably
#     later than the window maps; every driver call polls find_app, so
#     wait here (up to 120s) before handing over to the scenario.
for _i in $(seq 1 60); do
    if "$SYS_PY" "$MOCKS/atspi_drive.py" dumpframe >/dev/null 2>&1; then
        echo "A11Y-READY after ${_i} polls"
        break
    fi
    sleep 2
done

# 5. The scenario drives the GUI + takes screenshots.
set +e
bash "$SCENARIO"
RC=$?
set -e

# Post-scenario evidence screenshot (non-black pipeline: snap.py verifies
# luminance itself and retries; failure is non-fatal for the scenario RC).
mkdir -p "$SANDBOX/shots"
SHOT_NAME=$(basename "$SCENARIO" .sh)
WID=$(xdotool search --onlyvisible --name "^SlackMem" 2>/dev/null | head -1 || true)
"$SYS_PY" "$MOCKS/snap.py" "$SANDBOX/shots/$SHOT_NAME.png" "$DISPLAY" "$WID" || true

kill "$APP_PID" 2>/dev/null || true
sleep 1.5
pkill -f mock_servers.py 2>/dev/null || true
exit "$RC"
