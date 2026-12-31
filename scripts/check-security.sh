#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="${HOME}/.cargo/bin:${PATH}"

STRICT=false
STAGED_ONLY=false
for arg in "$@"; do
    case "$arg" in
        --strict) STRICT=true ;;
        --staged-only) STAGED_ONLY=true ;;
    esac
done

RUN_RUST_CHECKS=true
RUN_WORKFLOW_AUDIT=true
if [ "$STAGED_ONLY" = true ] && git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    STAGED_FILES=$(git diff --cached --name-only --diff-filter=ACMR)
    if [ -z "$STAGED_FILES" ] || ! echo "$STAGED_FILES" | grep -qE '(^|/)(Cargo\.toml|Cargo\.lock|rust-toolchain\.toml|build\.rs|\.cargo/.*|.*\.rs)$'; then
        RUN_RUST_CHECKS=false
    fi
    if [ -z "$STAGED_FILES" ] || ! echo "$STAGED_FILES" | grep -qE '^\.github/workflows/.*\.ya?ml$'; then
        RUN_WORKFLOW_AUDIT=false
    fi
fi

if [ "$RUN_RUST_CHECKS" = true ]; then
    echo "=== [1/5] Formatting check (cargo fmt) ==="
    cargo fmt --all -- --check

    echo "=== [2/5] Clippy lints (production strict + test strict) ==="
    cargo clippy --workspace --lib -- -D warnings -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic
    cargo clippy --workspace --tests -- -D warnings
else
    echo "=== [1/5] & [2/5] Skipping Rust fmt & clippy (no staged Rust/config files) ==="
fi

echo "=== [3/5] Secrets scan (gitleaks) ==="
if command -v gitleaks >/dev/null 2>&1; then
    if [ "$STAGED_ONLY" = true ]; then
        gitleaks git --pre-commit --staged --no-banner --redact .
    else
        gitleaks git --no-banner --redact .
    fi
elif [ "$STRICT" = true ]; then
    echo "ERROR: gitleaks not found in PATH" >&2
    exit 1
else
    echo "[WARN] gitleaks not found; skipping secrets scan"
fi

if [ "$RUN_RUST_CHECKS" = true ]; then
    echo "=== [4/5] Rust vulnerability audit (cargo-audit) ==="
    if command -v cargo-audit >/dev/null 2>&1 || cargo audit --version >/dev/null 2>&1; then
        if AUDIT_OUT=$(cargo audit 2>&1); then
            echo "$AUDIT_OUT"
        elif echo "$AUDIT_OUT" | grep -qiE "fetch|network|dns|resolve|connect|tls|http|failed to clone"; then
            echo "[WARN] Network unavailable for advisory DB update; running cargo audit --no-fetch"
            cargo audit --no-fetch
        else
            echo "$AUDIT_OUT" >&2
            exit 1
        fi
    elif [ "$STRICT" = true ]; then
        echo "ERROR: cargo-audit not found" >&2
        exit 1
    else
        echo "[WARN] cargo-audit not found; skipping"
    fi
else
    echo "=== [4/5] Skipping Rust audit (no staged Rust/config files) ==="
fi

if [ "$RUN_WORKFLOW_AUDIT" = true ]; then
    echo "=== [5/5] GitHub Actions workflow security audit (zizmor) ==="
    if [ -d ".github/workflows" ]; then
        if command -v zizmor >/dev/null 2>&1; then
            zizmor --offline .github/workflows
        elif [ "$STRICT" = true ] && { [ -n "${CI:-}" ] || [ "$STAGED_ONLY" != true ]; }; then
            echo "ERROR: zizmor not found in PATH" >&2
            exit 1
        else
            echo "[WARN] zizmor not found; skipping GitHub Actions workflow audit locally"
        fi
    else
        echo "No .github/workflows directory present; skipping workflow audit."
    fi
else
    echo "=== [5/5] Skipping GitHub Actions workflow audit (no staged .github/workflows files) ==="
fi

echo "=== All security and quality checks passed! ==="
