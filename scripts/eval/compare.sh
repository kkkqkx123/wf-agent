#!/usr/bin/env bash
# Print the builtin vs economic A/B table for the real-log fixtures.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p wf-execution-shared --test compaction_eval fixture_replay_economic_ab -- --nocapture
