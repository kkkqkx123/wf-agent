#!/usr/bin/env bash
# Scaffold a new plugin from one of the checked-in templates.
#
# Usage:
#   tools/plugin-scaffold/scaffold.sh <kind> <output-dir> [plugin-id]
#
# Kinds:
#   rust-native  c-native  lua  wasm-rust  wasm-go  wasm-python
#
# Placeholders substituted in every text file:
#   {{PLUGIN_ID}}  plugin id (kebab-case, defaults to the output directory name)
#   {{SNAKE_ID}}   plugin id with dashes replaced by underscores
#   {{SDK_PATH}}   path to crates/foundation/wf-plugin-sdk relative to output

set -euo pipefail

usage() {
    sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'
    exit 1
}

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
    usage
fi

KIND="$1"
OUT_ARG="$2"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
SDK_DIR="$REPO_ROOT/crates/foundation/wf-plugin-sdk"
TEMPLATE_DIR="$SCRIPT_DIR/templates/$KIND"

if [ ! -d "$SDK_DIR" ]; then
    echo "error: SDK directory not found at $SDK_DIR" >&2
    exit 1
fi
if [ ! -d "$TEMPLATE_DIR" ]; then
    echo "error: unknown plugin kind '$KIND'" >&2
    echo "available: $(ls "$SCRIPT_DIR/templates" | tr '\n' ' ')" >&2
    exit 1
fi

if [ -e "$OUT_ARG" ] && [ -n "$(ls -A "$OUT_ARG" 2>/dev/null || true)" ]; then
    echo "error: output directory '$OUT_ARG' exists and is not empty" >&2
    exit 1
fi
mkdir -p "$OUT_ARG"
OUT_DIR="$(cd "$OUT_ARG" && pwd)"

if [ "$#" -eq 3 ]; then
    PLUGIN_ID="$3"
else
    PLUGIN_ID="$(basename "$OUT_DIR")"
fi
PLUGIN_ID="$(printf '%s' "$PLUGIN_ID" | tr '[:upper:]' '[:lower:]' | sed -E 's/[^a-z0-9]+/-/g; s/^-+//; s/-+$//')"
if [ -z "$PLUGIN_ID" ]; then
    echo "error: could not derive a plugin id from '$OUT_ARG'; pass it explicitly" >&2
    exit 1
fi
if ! printf '%s' "$PLUGIN_ID" | grep -Eq '^[a-z0-9]+(-[a-z0-9]+)*$'; then
    echo "error: plugin id '$PLUGIN_ID' must be lowercase kebab-case" >&2
    exit 1
fi
SNAKE_ID="$(printf '%s' "$PLUGIN_ID" | tr '-' '_')"

if command -v realpath >/dev/null 2>&1; then
    SDK_PATH="$(realpath --relative-to="$OUT_DIR" "$SDK_DIR")"
else
    SDK_PATH="$(python3 -c 'import os,sys; print(os.path.relpath(sys.argv[1], sys.argv[2]))' "$SDK_DIR" "$OUT_DIR")"
fi
SDK_PATH="${SDK_PATH//\\//}"

cp -R "$TEMPLATE_DIR/." "$OUT_DIR/"

python3 - "$OUT_DIR" "$PLUGIN_ID" "$SNAKE_ID" "$SDK_PATH" <<'PY'
import pathlib
import sys

out_dir, plugin_id, snake_id, sdk_path = sys.argv[1:5]
subs = [
    ("{{PLUGIN_ID}}", plugin_id),
    ("{{SNAKE_ID}}", snake_id),
    ("{{SDK_PATH}}", sdk_path),
]
for path in pathlib.Path(out_dir).rglob("*"):
    if not path.is_file():
        continue
    try:
        text = path.read_text()
    except UnicodeDecodeError:
        continue
    replaced = text
    for needle, value in subs:
        replaced = replaced.replace(needle, value)
    if replaced != text:
        path.write_text(replaced)
PY

echo "created $KIND plugin '$PLUGIN_ID' in $OUT_DIR"
case "$KIND" in
    rust-native)
        echo "next: cd $OUT_DIR && cargo build --release"
        ;;
    c-native)
        echo "next: make -C $OUT_DIR"
        ;;
    lua)
        echo "next: load $OUT_DIR/plugin.toml through the plugin engine"
        ;;
    wasm-rust)
        echo "next: cd $OUT_DIR && rustup target add wasm32-unknown-unknown && cargo build --release --target wasm32-unknown-unknown"
        ;;
    wasm-go)
        echo "next: cd $OUT_DIR && make deps && make build（需要 TinyGo 0.34+）"
        ;;
    wasm-python)
        echo "next: cd $OUT_DIR && make bindings && make build（需要 componentize-py）"
        ;;
esac
