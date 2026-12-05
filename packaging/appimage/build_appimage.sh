#!/usr/bin/env bash
# SlackMem universal AppImage build (PSD 8.1): linuxdeploy + the GTK4
# plugin bundle the app AND its GTK/Libadwaita libs for glibc >= 2.38
# hosts. Run from the repo root: packaging/appimage/build_appimage.sh
set -euo pipefail

APP_ID="io.slackmem.SlackMem"
APP_DIR="packaging/appimage/AppDir"
DEPLOY_TOOL="${LINUXDEPLOY:-packaging/appimage/linuxdeploy-x86_64.AppImage}"

GTK_PLUGIN="${GTK_PLUGIN_TOOL:-packaging/appimage/linuxdeploy-plugin-gtk}"

if [[ ! -x "$DEPLOY_TOOL" ]]; then
    echo "downloading linuxdeploy + GTK4 plugin (one-time)..." >&2
    curl -fsSL -o "$DEPLOY_TOOL" \
        "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage"
    chmod +x "$DEPLOY_TOOL"
fi

if [[ ! -x "$GTK_PLUGIN" ]]; then
    echo "downloading linuxdeploy-plugin-gtk (one-time)..." >&2
    curl -fsSL -o "$GTK_PLUGIN" \
        "https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh"
    chmod +x "$GTK_PLUGIN"
fi

# Skip the rebuild when a verified binary is already present (the QA loop
# re-packages a pinned binary; pass FORCE_BUILD=1 to rebuild).
if [[ ! -x target/release/slackmem || -n "${FORCE_BUILD:-}" ]]; then
    cargo build --release
fi

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/usr/bin" "$APP_DIR/usr/share/applications" \
         "$APP_DIR/usr/share/icons/hicolor/scalable/apps" \
         "$APP_DIR/usr/share/metainfo"
install -m755 target/release/slackmem "$APP_DIR/usr/bin/slackmem"
install -m644 packaging/deb/io.slackmem.SlackMem.desktop \
    "$APP_DIR/usr/share/applications/$APP_ID.desktop"
install -m644 packaging/icon/io.slackmem.SlackMem.svg \
    "$APP_DIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
install -m644 packaging/deb/io.slackmem.SlackMem.metainfo.xml \
    "$APP_DIR/usr/share/metainfo/$APP_ID.metainfo.xml"
# linuxdeploy aborts before writing the output AppImage when .DirIcon is
# missing (its stderr shows `ERROR: <AppDir>/.DirIcon`, yet the run still
# prints the squashfs/success blurbs — builds 4-8 all silently shipped the
# stale dist file). It also requires a RASTER icon here: an SVG .DirIcon
# fails with `Problem: .DirIcon is an SVG image`. Install the generated
# PNG as .DirIcon (a real file, per the AppImage spec).
install -m644 packaging/icon/io.slackmem.SlackMem.png "$APP_DIR/.DirIcon"

export LINUXDEPLOY_OUTPUT_APPIMAGE="dist/SlackMem-1.0.0-x86_64.AppImage"
export UPDATE_INFORMATION="gh-releases-zsync|kimpearce888/slackmem|latest|SlackMem-*-x86_64.AppImage.zsync"
mkdir -p dist
"$DEPLOY_TOOL" \
    --appdir "$APP_DIR" \
    --plugin gtk \
    --output appimage

# Relocate the tool's output: under APPIMAGE_EXTRACT_AND_RUN linuxdeploy
# names the file itself (SlackMem-x86_64.AppImage) and may drop it at the
# CWD root regardless of LINUXDEPLOY_OUTPUT_APPIMAGE (build 9-10 quirk).
# Verify the canonical path really changed — the echo alone lied for five
# consecutive builds while dist/ kept a days-old file.
OUTPUT_NAME="$(basename "$LINUXDEPLOY_OUTPUT_APPIMAGE")"
# v10 fix: the canonical path may already hold a STALE artifact from an
# earlier run — the old `if ! -f` guard then skipped the relocation and
# dist/ kept the days-old file while the fresh output sat at the CWD
# (proven by the 07:33 build). Prefer any candidate that is NEWER than
# what the canonical path currently holds.
for candidate in "$OUTPUT_NAME" "SlackMem-x86_64.AppImage"; do
    if [[ -f "$candidate" ]]; then
        if [[ ! -f "$LINUXDEPLOY_OUTPUT_APPIMAGE" ]] \
           || [[ "$candidate" -nt "$LINUXDEPLOY_OUTPUT_APPIMAGE" ]]; then
            mv -f "$candidate" "$LINUXDEPLOY_OUTPUT_APPIMAGE"
        fi
        break
    fi
done
if [[ -f "$LINUXDEPLOY_OUTPUT_APPIMAGE" ]]; then
    echo "AppImage at $LINUXDEPLOY_OUTPUT_APPIMAGE ($(stat -c %s "$LINUXDEPLOY_OUTPUT_APPIMAGE") bytes, $(stat -c %y "$LINUXDEPLOY_OUTPUT_APPIMAGE" | cut -c1-19))"
else
    echo "ERROR: no AppImage produced (looked for $OUTPUT_NAME / SlackMem-x86_64.AppImage)" >&2
    exit 1
fi
