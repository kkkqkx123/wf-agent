#!/usr/bin/env bash
set -euo pipefail

# Publish the workspace crates to crates.io in dependency order.
#
# Submodules are excluded: `crates/infra/llm-suite` and `crates/infra/simvec`
# live in their own repositories and ship through their own release flows
# (`simvec/scripts/publish.sh` for the engine and its CLI). They must be
# published first, at the versions the manifests require, because packaging
# resolves a dependency from the registry once the `path` is stripped.
#
# The order below is the dependency order of the workspace DAG: a crate is
# published only after every in-workspace crate it depends on.

DRY_RUN=false
if [[ "${1:-}" == "--dry-run" ]]; then
    DRY_RUN=true
fi

CRATES=(
    # foundation
    "crates/foundation/wf-types"
    "crates/foundation/wf-common"
    "crates/foundation/wf-core"
    "crates/foundation/wf-plugin-sdk"
    # infra
    "crates/infra/wf-metrics"
    "crates/infra/wf-storage"
    "crates/infra/checkpoint/checkpoint-base"
    "crates/infra/checkpoint/checkpoint-file"
    "crates/infra/checkpoint/checkpoint-state"
    "crates/infra/checkpoint/wf-checkpoint"
    "crates/infra/rag/vector-contracts"
    "crates/infra/rag/keyword-contracts"
    "crates/infra/rag/source-contracts"
    "crates/infra/rag/wf-rag"
    "crates/infra/wf-syntax"
    "crates/infra/wf-integration"
    "crates/infra/wf-pricing"
    "crates/infra/wf-llm-catalog"
    "crates/infra/wf-llm"
    "crates/infra/wf-script"
    "crates/infra/wf-config"
    "crates/infra/wf-sandbox"
    "crates/infra/wf-shell"
    "crates/infra/wf-plugin"
    # tui low-level crates
    "crates/app/tui/tui-clock"
    # app-shared crates consumed by both the TUI stack and the CLIs
    "crates/app/wf-client"
    "crates/app/cli/wf-cli-shared"
    # tui low-level crates
    "crates/app/tui/tui-terminal"
    "crates/app/tui/tui-style"
    "crates/app/tui/tui-markdown"
    "crates/app/tui/tui-core"
    "crates/app/tui/tui-components"
    "crates/app/tui/tui-debug"
    "crates/app/tui/tui-render"
    # engine
    "crates/engine/wf-tools"
    "crates/engine/wf-resource"
    "crates/engine/wf-execution-shared"
    "crates/engine/wf-chat"
    "crates/engine/wf-agent"
    "crates/engine/wf-workflow"
    # app
    "crates/app/wf-api"
    "crates/app/wf-runtime"
    "crates/app/wf-server"
    "crates/app/debugger"
    # cli
    "crates/app/cli/wf-headless"
    "crates/app/cli/wf-mini"
    "crates/app/cli/wf-tui"
    "crates/app/cli/wf-cli-demo"
)

# Workspace version, used by the crates that inherit `version.workspace = true`.
workspace_version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
if [[ -z "$workspace_version" ]]; then
    echo "error: no version in [workspace.package] of Cargo.toml" >&2
    exit 1
fi

for crate in "${CRATES[@]}"; do
    manifest="$crate/Cargo.toml"
    # The package name comes from the manifest, not the directory: the two can
    # differ (e.g. crates/app/debugger holds package `wf-debugger`).
    name=$(awk '
        /^\[package\]/ { in_pkg = 1; next }
        /^\[/ { in_pkg = 0 }
        in_pkg && /^name[[:space:]]*=/ {
            sub(/^[^"]*"/, ""); sub(/".*/, ""); print; exit
        }
    ' "$manifest")
    version=$(sed -n 's/^version *= *"\(.*\)".*/\1/p' "$manifest" | head -1)
    if [[ -z "$version" ]]; then
        version="$workspace_version"
    fi
    echo "=== Publishing $name v$version ==="
    # Skip if this version is already on crates.io (User-Agent is required by
    # the crates.io API).
    if curl -sf -A "wf-agent-publish-script" -o /dev/null "https://crates.io/api/v1/crates/$name/$version"; then
        echo "Skipping $name v$version: already published."
        echo ""
        continue
    fi

    set +e
    if $DRY_RUN; then
        cargo publish --dry-run --allow-dirty --registry crates-io --manifest-path "$manifest"
    else
        cargo publish --allow-dirty --registry crates-io --manifest-path "$manifest"
    fi
    rc=$?
    set -e
    if [[ $rc -ne 0 ]]; then
        if $DRY_RUN; then
            # In dry-run mode crates.io cannot resolve the in-workspace
            # dependencies that this run has not published yet.
            echo "WARNING: dry-run failed for $name (likely unpublished workspace deps); continuing."
            echo ""
        else
            exit $rc
        fi
    fi
done

echo "All crates published successfully."
