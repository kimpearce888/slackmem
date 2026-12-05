#!/usr/bin/env bash
# Build the two shipped SlackMem artifacts from the repo source:
#   dist/slackmem_<ver>_amd64.deb          (cargo deb, Depends auto-computed)
#   dist/SlackMem-1.0.0-x86_64.AppImage    (linuxdeploy + GTK4 plugin bundle)
# plus dist/SHA256SUMS.txt for release integrity.
#
# Usage: scripts/build_packages.sh [--skip-build]
#   --skip-build   reuse target/release/slackmem when it is already built
#                  and verified (QA harness repack path).
#
# Requires: cargo, cargo-deb (cargo install cargo-deb), dpkg, curl.
# System build deps: libgtk-4-dev, libadwaita-1-dev (>= 1.5), libsecret-1-dev,
# pkg-config. Runtime bundling needs no FUSE: linuxdeploy runs with
# APPIMAGE_EXTRACT_AND_RUN=1.
#
# Optional env (sandbox toolchains only): GTK_SYSROOT=<dir> sets
#   PKG_CONFIG_SYSROOT_DIR and the GTK plugin library path to <dir>.
set -euo pipefail
cd "$(dirname "$0")/.."

mkdir -p dist

echo "[1/5] release binary"
if [[ "${1:-}" == "--skip-build" && -x target/release/slackmem ]]; then
    echo "      reusing pinned target/release/slackmem"
else
    cargo build --release
fi

echo "[2/5] debian package (cargo deb)"
cargo deb --quiet --no-build 2>/dev/null || cargo deb --quiet
DEB=$(ls -t target/debian/slackmem_*.deb | head -1)
cp -f "$DEB" dist/

echo "[3/5] staging dir for clean-env verification"
DPKG_STAGE="${DPKG_STAGE:-/tmp/slackmem_pkg_stage}"
rm -rf "$DPKG_STAGE"
mkdir -p "$DPKG_STAGE"
dpkg -x "$DEB" "$DPKG_STAGE"
test -x "$DPKG_STAGE/usr/bin/slackmem"
test -f "$DPKG_STAGE/usr/share/applications/io.slackmem.SlackMem.desktop"
test -f "$DPKG_STAGE/usr/share/metainfo/io.slackmem.SlackMem.metainfo.xml"

echo "[4/5] AppImage (linuxdeploy + GTK4 plugin)"
export APPIMAGE_EXTRACT_AND_RUN=1
export ARCH=x86_64
if [[ -n "${GTK_SYSROOT:-}" ]]; then
    # Sandbox toolchains only: point the GTK plugin and pkg-config at a
    # sysroot that actually contains the gtk-4.0 module tree.
    export LD_GTK_LIBRARY_PATH="$GTK_SYSROOT/usr/lib/x86_64-linux-gnu"
    export PKG_CONFIG_SYSROOT_DIR="$GTK_SYSROOT"
fi
bash packaging/appimage/build_appimage.sh

echo "[5/5] SHA-256 checksums"
(
    cd dist
    sha256sum slackmem_*.deb SlackMem-*-x86_64.AppImage > SHA256SUMS.txt
    cat SHA256SUMS.txt
)

ls -la dist/
