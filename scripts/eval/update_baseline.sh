#!/usr/bin/env bash
# Regenerate the frozen builtin baseline snapshots. Run only with a PR
# explanation of why the metrics moved (price card, limits, or planner).
set -euo pipefail
cd "$(dirname "$0")/../.."
INSTA_UPDATE=always cargo test -p wf-execution-shared --test compaction_eval fixture_replay_builtin_matches_frozen_baseline
