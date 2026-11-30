#!/usr/bin/env bash
set -euo pipefail

echo "=== SlackMem Verification Gate ==="

# 1. Static policy checks (enforce non-negotiable architectural & safety rules)
if [[ -d "src" ]]; then
    echo "[1/4] Running static safety & architecture policy checks..."

    # Rule: Never enable Unsloth Studio host tools
    if grep -rnE '"enable_tools"[[:space:]]*:[[:space:]]*true' src/ >/dev/null 2>&1; then
        echo "FAIL: Forbidden '\"enable_tools\": true' detected in src/."
        exit 1
    fi

    # Rule: Never route Ollama through /v1/chat/completions
    if [[ -d "src/features/llm_providers/subfeatures/ollama" ]]; then
        if grep -rn '/v1/chat/completions' src/features/llm_providers/subfeatures/ollama/ >/dev/null 2>&1; then
            echo "FAIL: Ollama subfeature must use native /api/chat, never /v1/chat/completions."
            exit 1
        fi
    fi

    # Rule: No forbidden dependencies in Cargo.toml
    if [[ -f "Cargo.toml" ]]; then
        if grep -rnE '^[[:space:]]*(sqlite-vec|tauri|webkit2gtk)[[:space:]]*=' Cargo.toml >/dev/null 2>&1; then
            echo "FAIL: Forbidden dependency (sqlite-vec, tauri, or webkit2gtk) found in Cargo.toml."
            exit 1
        fi
    fi

    # Rule: Prevent direct cross-feature internal imports (sibling feature internals)
    if [[ -d "src/features" ]]; then
        while IFS= read -r -d '' rsfile; do
            rel="${rsfile#src/features/}"
            own_feature="${rel%%/*}"
            while IFS= read -r match; do
                target_feature="$(echo "$match" | sed -E 's/.*crate::features::([a-zA-Z0-9_]+).*/\1/')"
                if [[ -n "$target_feature" && "$target_feature" != "$own_feature" ]]; then
                    echo "FAIL: Cross-feature import in $rsfile -> crate::features::$target_feature"
                    echo "      Communicate strictly via src/core/ traits or event bus."
                    exit 1
                fi
            done < <(grep -oE 'crate::features::[a-zA-Z0-9_]+' "$rsfile" 2>/dev/null || true)
        done < <(find src/features -name '*.rs' -print0)
    fi
else
    echo "[1/4] Skipping static checks (src/ not initialized yet)."
fi

if [[ ! -f "Cargo.toml" ]]; then
    echo "INFO: Cargo.toml not created yet. Gate passes for pre-scaffold state."
    exit 0
fi

echo "[2/4] Checking formatting (cargo fmt)..."
cargo fmt --all -- --check

echo "[3/4] Running Clippy lints (-D warnings)..."
cargo clippy --all-targets -- -D warnings

echo "[4/4] Running test suite..."
cargo test --all-targets

echo "=== ALL VERIFICATION GATES PASSED ==="
