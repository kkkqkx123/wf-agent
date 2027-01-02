#!/usr/bin/env bash
# Build or syntax-check every plugin language example that can be built with
# the toolchains present on the machine, then run the end-to-end wasm check.
#
# Usage (from anywhere):
#   bash tools/ci/check-plugin-examples.sh
#
# Missing optional toolchains (cc, wasm target, gofmt, python3) are reported
# as skips instead of failures so the gate stays useful on minimal hosts.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
EXAMPLES="$ROOT/crates/infra/wf-plugin/examples"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

if [ -d "$HOME/.cargo/bin" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

echo "==> native-c (cc compile)"
CC_BIN="${CC:-cc}"
if command -v "$CC_BIN" >/dev/null 2>&1; then
    "$CC_BIN" -O2 -fPIC -Wall -Wextra -Werror -shared \
        -o "$TMP_DIR/native_c_plugin.so" "$EXAMPLES/native-c/plugin.c"
else
    echo "skip: C compiler '$CC_BIN' not found"
fi

echo "==> wasm-echo (rust wasm32 build)"
WASM_BUILT=0
if command -v cargo >/dev/null 2>&1 && cargo --version >/dev/null 2>&1 \
    && rustup target list --installed 2>/dev/null | grep -qx 'wasm32-unknown-unknown'; then
    (cd "$EXAMPLES/wasm-echo" && cargo build --release --target wasm32-unknown-unknown --offline)
    WASM_BUILT=1
else
    echo "skip: cargo or wasm32-unknown-unknown target not installed"
fi

echo "==> wasm-python (syntax check)"
if command -v python3 >/dev/null 2>&1; then
    python3 -m py_compile "$EXAMPLES/wasm-python/plugin/exports.py" \
        "$EXAMPLES/wasm-python/plugin/__init__.py"
else
    echo "skip: python3 not found"
fi

echo "==> wasm-go (gofmt check)"
if command -v gofmt >/dev/null 2>&1; then
    unformatted="$(gofmt -l "$EXAMPLES/wasm-go")"
    if [ -n "$unformatted" ]; then
        echo "error: gofmt needed for:" >&2
        echo "$unformatted" >&2
        exit 1
    fi
else
    echo "skip: gofmt not found"
fi

if [ "$WASM_BUILT" -eq 1 ] && [ "${WF_SKIP_WASM_VERIFY:-0}" != "1" ]; then
    echo "==> wasm-verify (end-to-end load and dispatch)"
    FIXTURE_DIR="$TMP_DIR/wasm-echo-fixture"
    mkdir -p "$FIXTURE_DIR"
    cp "$EXAMPLES/wasm-echo/plugin.toml" "$FIXTURE_DIR/plugin.toml"
    cp "$EXAMPLES/wasm-echo/target/wasm32-unknown-unknown/release/wasm_echo.wasm" "$FIXTURE_DIR/wasm_echo.wasm"
    (cd "$EXAMPLES/wasm-verify" && cargo run --offline -q -- "$FIXTURE_DIR")
else
    echo "skip: wasm-verify end-to-end run"
fi

echo "plugin-examples: ok"
