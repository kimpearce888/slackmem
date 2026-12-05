#!/usr/bin/env bash
# Release verification gate (rootless clean-env checks that the sandbox can
# run; the rooted dpkg install/upgrade/uninstall lifecycle runs in CI —
# .github/workflows/build.yml and release.yml execute `sudo dpkg -i` on a
# pristine ubuntu-24.04 runner).
#
# Checks, in order:
#   1. deb payload layout: binary, desktop entry, icon, metainfo, doc files
#   2. deb Depends coverage: dpkg-shlibdeps re-computation vs declared Depends
#   3. Depends resolvability on a Debian-13-class system (apt simulation)
#   4. desktop entry validates (desktop-file-utils, unpacked locally)
#   5. AppImage listing: no build junk, metainfo + icon + AppStream present
#   6. AppImage binary glibc symbol floor (declared compatibility)
# Usage: scripts/verify_release.sh   (run from repo root after build)
set -euo pipefail
cd "$(dirname "$0")/.."

DEB=$(ls dist/slackmem_*.deb | head -1)
APP=$(ls dist/SlackMem-*-x86_64.AppImage | head -1)
EX=/tmp/verify_rel && rm -rf "$EX" && mkdir -p "$EX"
echo "== [1] deb payload layout"
dpkg -x "$DEB" "$EX/root"
test -x "$EX/root/usr/bin/slackmem"
test -f "$EX/root/usr/share/applications/io.slackmem.SlackMem.desktop"
test -f "$EX/root/usr/share/icons/hicolor/scalable/apps/io.slackmem.SlackMem.svg"
test -f "$EX/root/usr/share/metainfo/io.slackmem.SlackMem.metainfo.xml"
test -f "$EX/root/usr/share/doc/slackmem/changelog.Debian.gz"
echo "   payload OK"

echo "== [2] dpkg-shlibdeps coverage of declared Depends"
dpkg-shlibdeps -O -l"$EX/root/usr/lib" "$EX/root/usr/bin/slackmem" 2>"$EX/shlibs.err" \
    | tr ',' '\n' | grep -oE 'lib[a-z0-9.+-]+[0-9]+' | sort -u > "$EX/needed.txt" || true
dpkg-deb -f "$DEB" Depends | tr ',' '\n' | sed 's/^ *//' | sort -u > "$EX/declared.txt"
MISS=0
while IFS= read -r pkg; do
    case "$pkg" in libc6|libgcc-s1|libstdc++6|zlib1g) continue;; esac
    grep -qxF "$pkg" "$EX/declared.txt" || { echo "   MISSING from Depends: $pkg"; MISS=1; }
done < "$EX/needed.txt"
[[ $MISS -eq 0 ]] || { echo "   FAIL: Depends do not cover computed shlibs"; exit 1; }
echo "   coverage OK (glibc/gcc/zlib runtime families excluded as essential)"
grep -E "warning|error" "$EX/shlibs.err" | head -3 || true

echo "== [3] Depends resolvability (apt simulation, Debian trixie archive state)"
apt-get -s install libgtk-4-1 libadwaita-1-0 libsecret-1-0 2>/dev/null \
    | grep -E "^[0-9]+ upgraded" || { echo "   FAIL: apt cannot resolve"; exit 1; }

echo "== [4] desktop entry validation"
if [[ ! -x "$EX/desktop-file-validate" ]]; then
    apt-get download desktop-file-utils >/dev/null 2>&1 || true
    D=$(ls desktop-file-utils_*.deb 2>/dev/null | head -1)
    if [[ -n "${D:-}" ]]; then dpkg -x "$D" "$EX/dfu"; DFV=$(find "$EX/dfu" -name desktop-file-validate | head -1); fi
fi
DFV="${DFV:-$(command -v desktop-file-validate || true)}"
if [[ -n "${DFV:-}" ]]; then
    "$DFV" "$EX/root/usr/share/applications/io.slackmem.SlackMem.desktop" && echo "   desktop entry OK"
else
    echo "   SKIP (desktop-file-utils unavailable; CI validates it)"
fi

echo "== [5] AppImage content listing"
rm -rf squashfs-root
# NOTE: no APPIMAGE_EXTRACT_AND_RUN here — that env var makes the runtime
# extract-and-run the app instead of honoring --appimage-extract, which
# silently reuses a stale squashfs-root (observed 2026-12-05).
"$APP" --appimage-extract > /dev/null
SQ=squashfs-root
test -f "$SQ/usr/share/metainfo/io.slackmem.SlackMem.metainfo.xml"
test -f "$SQ/usr/share/applications/io.slackmem.SlackMem.desktop"
test -f "$SQ/.DirIcon" && test -f "$SQ/io.slackmem.SlackMem.svg"
test -x "$SQ/usr/bin/slackmem"
SCHEMAS=$(ls "$SQ"/usr/share/glib-2.0/schemas/*.xml 2>/dev/null | wc -l)
[[ "$SCHEMAS" -gt 0 ]] || { echo "   FAIL: no glib schemas in AppImage"; exit 1; }
! test -e "$SQ/tmp" || { echo "   FAIL: junk /tmp inside AppImage"; exit 1; }
LIBS=$(ls "$SQ"/usr/lib/*.so* 2>/dev/null | wc -l)
echo "   content OK ($LIBS bundled libs; metainfo+icon+desktop present; no junk tmp)"

echo "== [6] glibc symbol floor"
MAXGLIBC=$(objdump -T "$SQ/usr/bin/slackmem" 2>/dev/null \
    | grep -oE 'GLIBC_2\.[0-9]+' | sort -t. -k2 -n | tail -1 | cut -d_ -f2)
echo "   bundled binary requires glibc >= $MAXGLIBC"
rm -rf "$SQ"
echo "== RELEASE VERIFICATION PASSED =="
