#!/usr/bin/env bash
set -euo pipefail

echo "=== SlackMem Linux Environment Preflight ==="
MISSING=0

check_cmd() {
    local cmd="$1"
    if command -v "$cmd" >/dev/null 2>&1; then
        printf "  [OK]   %-14s (%s)
" "$cmd" "$(command -v "$cmd")"
    else
        printf "  [MISS] %-14s not found in PATH
" "$cmd"
        MISSING=1
    fi
}

check_pkg() {
    local pkg="$1"
    local min_ver="${2:-}"
    if pkg-config --exists "$pkg" 2>/dev/null; then
        local ver
        ver="$(pkg-config --modversion "$pkg")"
        if [[ -n "$min_ver" ]] && ! pkg-config --atleast-version="$min_ver" "$pkg" 2>/dev/null; then
            printf "  [WARN] %-14s found %s, need >= %s
" "$pkg" "$ver" "$min_ver"
            MISSING=1
        else
            printf "  [OK]   %-14s (%s)
" "$pkg" "$ver"
        fi
    else
        printf "  [MISS] %-14s pkg-config metadata not found
" "$pkg"
        MISSING=1
    fi
}

for cmd in rustc cargo pkg-config gcc cmake make perl jq git; do
    check_cmd "$cmd"
done

if command -v pkg-config >/dev/null 2>&1; then
    check_pkg "gtk4" "4.12"
    check_pkg "libadwaita-1" "1.5"
fi

# Non-fatal check for Chromium-based browser (needed only at runtime for one-shot CDP login)
BROWSER_FOUND=""
for b in chromium chromium-browser google-chrome google-chrome-stable brave brave-browser microsoft-edge; do
    if command -v "$b" >/dev/null 2>&1; then
        BROWSER_FOUND="$b"
        break
    fi
done
if [[ -n "$BROWSER_FOUND" ]]; then
    printf "  [OK]   %-14s (%s - for CDP login)
" "browser" "$BROWSER_FOUND"
else
    printf "  [INFO] %-14s none detected (headless tests OK; required for live Slack CDP login)
" "browser"
fi

# Verify specs exist
for doc in docs/slackmem_prd.md docs/slackmem_psd.md; do
    if [[ -f "$doc" ]]; then
        printf "  [OK]   %-14s present
" "$doc"
    else
        printf "  [WARN] %-14s missing — copy PRD/PSD into docs/ before starting agent loop
" "$doc"
    fi
done

if [[ "$MISSING" -ne 0 ]]; then
    echo ""
    echo "Missing required Linux build dependencies. Install them with:"
    echo "  Ubuntu/Debian: sudo apt install -y build-essential pkg-config cmake perl jq libgtk-4-dev libadwaita-1-dev"
    echo "  Fedora:        sudo dnf install -y gcc gcc-c++ make cmake perl jq pkgconf-pkg-config gtk4-devel libadwaita-devel"
    echo "  Arch Linux:    sudo pacman -S --needed base-devel cmake perl jq pkgconf gtk4 libadwaita"
    exit 1
fi

echo "=== Environment Ready ==="
