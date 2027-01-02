#!/usr/bin/env bash
# Repository-wide check gate (local CI entry).
#
# Usage (from the repository root):
#   bash tools/ci/check.sh
#
# Runs every canonical gate once, fail-fast. No hosted CI (e.g. GitHub
# Actions) is wired yet; this script is the single entry both humans and
# future CI runners invoke.
#
# Notes:
# - Tool-managed files (e.g. under project.inlang/) stay out of the format
#   gate via .prettierignore, so `format:check` (prettier --check .) is safe
#   to run as-is.
# - clippy and the full vitest suite take a while; that cost belongs here
#   so day-to-day editing stays free of extra compilation.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WEB_APP="$ROOT/apps/web-app"

section() {
	echo ""
	echo "==> $1"
}

section "web-app i18n (parity, coverage, dead keys)"
npm --prefix "$WEB_APP" run lint:i18n

section "web-app types (tsc, both tsconfigs)"
npm --prefix "$WEB_APP" run typecheck

section "web-app templates (svelte-check)"
npm --prefix "$WEB_APP" run check

section "web-app unit tests (vitest)"
npm --prefix "$WEB_APP" test

section "web-app formatting (prettier)"
npm --prefix "$WEB_APP" run format:check

section "rust lints (clippy, all targets and features)"
cargo clippy --all-targets --all-features --manifest-path "$ROOT/Cargo.toml"

section "plugin bindings (cross-language contract drift)"
python3 "$ROOT/tools/ci/check-plugin-bindings.py"

section "plugin examples (build and end-to-end)"
bash "$ROOT/tools/ci/check-plugin-examples.sh"

section "deploy templates (drift check, no writes)"
bash "$ROOT/scripts/sync-deploy.sh" --check

echo ""
echo "All gates passed."
