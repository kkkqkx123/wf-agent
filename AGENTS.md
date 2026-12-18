# Developer Guide

This document provides essential information for AI agents working with the Modular Agent Framework.

**No-backward-compatible**
At present, the project is in the development stage and there is no need to specifically consider backward compatibility. It is important to maintain a reasonable architecture.

**Document Reference Rule**
Prohibit the use of any document structure identifiers (e.g., P1, P2-3, §4.1, phase3, G2, etc.) in code comments. Comments shall describe code intent only and shall not reference external document locations.

## Language

Always use English in code, comments, logging, error info. Use Chinese in docs.
**Never use any Chinese in any code files.**

## Project Overview

A modular agent framework that unifies graph-based workflow orchestration with autonomous LLM agent loops in a Rust.

## Code Architecture

Top level contains `apps/`, `Cargo.toml`, `rust-toolchain.toml`, `crates/`. The JS side uses npm workspaces rooted at `apps/package.json` (members: `web-app`); `tools/openapi-codegen` is a standalone npm package.

`apps/` contains `web-app`, the single frontend. A fixture-backed preview lives in the same project: `vite --mode preview` (npm scripts `dev:preview` / `build:preview` / `check:preview`) aliases `#lib/api/client` to `client.preview.ts`, serving all pages from `src/lib/fixtures` without a backend.

`crates/` contains four layers: `foundation/`, `infra/`, `engine/`, `app/`.

foundation layer: `wf-types`, `wf-common`, `wf-core`

infra layer: `wf-metrics`, `wf-config`, `wf-storage`, `wf-llm`, `wf-script`, `wf-sandbox`, `wf-shell`, `wf-plugin` (Lua/Native plugin system), `rag/` (RAG subsystem: internal contracts + facade, see below), `checkpoint/` (checkpoint subsystem: state + file history policy + storage engine)

engine layer: `wf-tools` (tool registry, executors, MCP), `wf-resource` (resource management: registries, rendering, custom resources), `wf-execution-shared` (shared execution infrastructure: interaction registry, interactive script session subsystem, single-shot LLM calls), `wf-chat` (chat primitive, stream folding, read-only tool round, conversation-tree rules), `wf-agent` (agent loop execution engine), `wf-workflow` (workflow graph execution engine)

app layer: `wf-api` (application-facing API facade), `wf-server` (HTTP transport layer), `wf-runtime` (runtime bootstrap), `cli/` (CLI frontends, peer of a future desktop app), `tui/` (low-level TUI building blocks, no `wf-` prefix)

cli layer: `wf-cli-shared` (TUI-free shared logic), `wf-headless` (headless CLI binary), `wf-tui` (full ratatui TUI facade: library + `wf` binary), `wf-cli-demo` (runnable examples for CLI forms)

tui layer: `tui-clock` (monotonic clock helper, leaf), `tui-terminal` (terminal backend, capabilities, sigint, stderr guard), `tui-style` (theme, animation, motion), `tui-markdown` (canonical parser dialect + Markdown streaming + render), `tui-core` (reducer, events, pacing, screen data, headless summary kernel), `tui-components` (widgets / overlays), `tui-render` (frame render + screen draw), `tui-debug` (diff recorder / debug views)

### Rust Crate Dependency DAG

foundation: wf-types ← wf-common ← wf-core

infra: wf-metrics wf-storage wf-config wf-script wf-llm wf-sandbox wf-shell wf-plugin rag/ checkpoint/

rag: vector-contracts (leaf: backend-neutral vector storage contracts, memory/simvec/Qdrant backends); source-contracts (leaf: backend-neutral data source reading + conversion ports); keyword-contracts (→ vector-contracts: backend-neutral keyword storage contracts); wf-rag (facade → vector-contracts/keyword-contracts/source-contracts: chunking, ingest/query, fusion, rerank, citations, keyword backends). Internal contracts carry no wf- prefix; only the facade keeps wf- prefix, mirroring checkpoint/.

checkpoint: checkpoint-base (leaf: errors, actors, policies, deltas, diff); checkpoint-state (→ checkpoint-base: execution snapshots, restore); checkpoint-file (→ checkpoint-base: file history, observe, branches, sqlite storage); wf-checkpoint (facade → checkpoint-base/checkpoint-state/checkpoint-file: coordinators + re-exports)

engine: wf-tools ← wf-resource ← wf-execution-shared ← wf-chat; wf-execution-shared ← wf-agent ← wf-workflow（wf-chat 与 wf-agent 平级，workflow 不依赖 chat）

app: wf-api wf-server wf-runtime

cli: wf-cli-shared ← wf-headless / wf-tui ← wf-cli-demo

tui: tui-clock (leaf); tui-terminal (→ wf-cli-shared); tui-style (→ tui-clock); tui-markdown (→ tui-style; hosts the canonical dialect module shared by its renderers); tui-core (→ tui-clock/tui-style/tui-markdown/tui-terminal/wf-api); tui-components (→ tui-core/tui-style/tui-markdown); tui-render (→ tui-components/tui-core/tui-style); tui-debug (→ tui-core)

`wf-tui` is a thin facade that re-exports every `tui/*` crate and keeps the application shell (`tui/interactive/state/screens/fetch/replay/size`).

`app/cli/` groups every CLI frontend under one submodule so a future desktop app can sit as a peer (`app/desktop/`) instead of mixing frontend crates with the core app facade (`wf-api` / `wf-server` / `wf-runtime`).

`app/tui/` holds the low-level TUI building blocks split out of the former monolithic `wf-tui` crate. These crates carry no `wf-` prefix so `wf-tui` can depend on them directly without implying they are top-level application products. The `tui/*` crates form their own strict DAG (leaf: `tui-clock`; `tui-terminal` may depend on `wf-cli-shared` for the shared `CliResult`/`CliError` types, which does not create a cycle because `wf-cli-shared` has no TUI dependencies).

`infra/checkpoint/` groups the checkpoint subsystem split out of the former monolithic `wf-checkpoint` crate, mirroring `app/cli/` + `app/tui/`. Internal crates carry no `wf-` prefix (`checkpoint-base`, `checkpoint-state`, `checkpoint-file`); only the externally integrated facade keeps the `wf-` prefix (`wf-checkpoint`). Upper layers (`wf-tools` / `wf-execution-shared` / `wf-agent` / `wf-workflow` / `wf-api` / `wf-runtime`) depend only on the `wf-checkpoint` facade, never on the internal crates directly. The `checkpoint/*` crates form their own strict DAG (leaf: `checkpoint-base`; `checkpoint-state` → `checkpoint-base`; `checkpoint-file` → `checkpoint-base`; `wf-checkpoint` → `checkpoint-base` / `checkpoint-state` / `checkpoint-file`).

`infra/rag/` groups the RAG subsystem, mirroring `infra/checkpoint/`. The former flat `rag-core` crate is now the facade `wf-rag`; internal contract crates carry no `wf-` prefix (`vector-contracts`, `keyword-contracts`, `source-contracts`). Hosts depend on `wf-rag` for pipelines and may depend directly on `vector-contracts` / `keyword-contracts` / `source-contracts` to hold backend-neutral handles. The `rag/*` crates form their own strict DAG (leaves: `vector-contracts`, `source-contracts`; `keyword-contracts` → `vector-contracts`; `wf-rag` → `vector-contracts` / `keyword-contracts` / `source-contracts`). `source-contracts` stays independent of `wf-rag`: source reading and conversion are input-side ports shared by the host, distinct from retrieval.

## Building and Running

```shell
cargo clippy --all-targets --all-features            # full compile check
bash scripts/sync-deploy.sh --check                  # deploy template drift check
```

## Web Frontend

`apps/web-app` is the single frontend (SvelteKit + Svelte 5 runes + Tailwind CSS 4). Design tokens live in `src/lib/ui/styles/tokens.css` and map into Tailwind in `src/app.css`; shared atoms live in `src/lib/ui/components/`, shared class builders in `src/lib/ui/components/variants.ts`. The token cheat sheet is `docs/design-tokens.md`.

- `npm run lint:ui` — UI convention check (`node scripts/check-ui-conventions.mjs`); fails when a page or component hand-rolls a surface, shadow, type step, layer, icon size, chip or keycap that a shared atom owns.
- `npm run lint:i18n` — merges message fragments, then checks that every UI string is referenced and every key resolves (`check-i18n.mjs` + `check-i18n-coverage.mjs`).
- `npm run check` — regenerates i18n output, syncs SvelteKit and runs `svelte-check`.

Tokens first: colors, radii, shadows, type steps, layers, icon sizes and diff colors are referenced through semantic tokens or the shared utility classes built on them, never as raw literals in a component. New tokens must define both light and dark values and be added to `docs/design-tokens.md`. Repeated class combinations belong in a shared atom or an exported class builder, and the convention check should gain a rule that rejects the raw form.

## Development Conventions

- Rust standard formatting (`cargo fmt`)
- `deploy/templates/` is generated: edit the source config, then re-run `scripts/sync-deploy.sh`
- Modular design following Rust conventions
- Time unit clarity: model-facing tool parameter descriptions must state the unit explicitly; new duration fields use `_ms` / `_secs` suffix or a unit comment; new code prefers `Duration` over bare numbers

## Testing

Test organization: unit tests in same file (`#[cfg(test)]`), separate `test.rs` for large files, integration tests in `tests/`, benchmarks in `benches/`.

## Coding Standards

- **Security**: Never use unwrap (use expect in tests). No unsafe except low-level ops, documented in `docs/archive/unsafe.md`.
- **Types**: Minimize `dyn`, prefer concrete types. All dynamic dispatch documented in `docs/archive/dynamic.md`.
- **Dependencies**: All sub-crates form a strict DAG (no circular deps between crates).

## Important Notes

1. **Rust deps**: Centralized in root `Cargo.toml` workspace section
2. **Plan/Design Document**: Avoid including complete code snippets. Mainly using concise natural language descriptions.

## Package Structure Management

The use of `mod.rs` files is prohibited. All modules must be defined as `<module_name>.rs` files in the parent directory (e.g., `foo.rs` instead of `foo/mod.rs`).
