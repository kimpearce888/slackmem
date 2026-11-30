#!/usr/bin/env bash
set -euo pipefail

# Proves Recursive Hierarchical Feature Independence:
# Temporarily removes each optional (removable = true) feature/subfeature folder
# one at a time, forces build.rs auto-discovery, runs `cargo check --tests`,
# and guarantees restoration via EXIT trap.

if [[ ! -f "Cargo.toml" || ! -d "src/features" ]]; then
    echo "SKIP: Cargo.toml or src/features not present yet."
    exit 0
fi

STAGING_DIR="$(mktemp -d "${TMPDIR:-/tmp}/slackmem-removal-gate.XXXXXX")"
MOVED_SRC=""
MOVED_DST=""

restore_module() {
    if [[ -n "$MOVED_SRC" && -d "$MOVED_DST" ]]; then
        mv "$MOVED_DST" "$MOVED_SRC"
        MOVED_SRC=""
        MOVED_DST=""
        [[ -f "build.rs" ]] && touch build.rs
    fi
    rm -rf "$STAGING_DIR"
}
trap restore_module EXIT INT TERM

MODULES=()
if [[ "${1:-}" != "" && "${1:-}" != "--all" ]]; then
    MODULES=("$1")
else
    while IFS= read -r -d '' toml; do
        if grep -Eq '^[[:space:]]*removable[[:space:]]*=[[:space:]]*true' "$toml"; then
            MODULES+=("$(dirname "$toml")")
        fi
    done < <(find src/features -name 'feature.toml' -print0 | sort -z)
fi

if [[ "${#MODULES[@]}" -eq 0 ]]; then
    echo "SKIP: No modules with 'removable = true' found under src/features/ yet."
    exit 0
fi

echo "=== Recursive Module Removal Verification (${#MODULES[@]} removable modules) ==="
PASSED=0
FAILED=0

for mod_dir in "${MODULES[@]}"; do
    if [[ ! -d "$mod_dir" ]]; then
        echo "  [ERR ] Directory not found: $mod_dir"
        FAILED=$((FAILED + 1))
        continue
    fi

    mod_name="$(echo "$mod_dir" | tr '/' '_')"
    MOVED_SRC="$mod_dir"
    MOVED_DST="$STAGING_DIR/$mod_name"

    mv "$MOVED_SRC" "$MOVED_DST"
    [[ -f "build.rs" ]] && touch build.rs

    if cargo check --tests --quiet 2>"$STAGING_DIR/check.err"; then
        printf "  [PASS] Removed %-52s -> compiled cleanly\n" "$mod_dir"
        PASSED=$((PASSED + 1))
    else
        printf "  [FAIL] Removed %-52s -> build broke!\n" "$mod_dir"
        sed 's/^/         /' "$STAGING_DIR/check.err" | head -n 30
        FAILED=$((FAILED + 1))
    fi

    mv "$MOVED_DST" "$MOVED_SRC"
    MOVED_SRC=""
    MOVED_DST=""
    [[ -f "build.rs" ]] && touch build.rs
done

echo "=== Removal Summary: $PASSED passed, $FAILED failed ==="
[[ "$FAILED" -eq 0 ]]
