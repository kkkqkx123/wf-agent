#!/usr/bin/env bash
# Run the compaction replay evaluation (frozen builtin baseline + A/B +
# invariant sweep). Fails on any structural violation or baseline drift.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p wf-execution-shared --test compaction_eval "$@"
