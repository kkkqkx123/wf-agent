# Integration backend demo

Minimal native plugin showing the smallest closed loop for a plugin-backed
external integration: one `integration-backend` declaration, one paired
`tool` definition, one `tool-type` executor.

The backend is declarative only (an endpoint plus the `tickets_` prefix);
execution travels through the paired executor, which here echoes its
arguments so the loop is observable without any external service. The
host validates the descriptor, namespaces the tools, and fails activation
loudly on misconfiguration; see `docs/infra/plugin/integration-backends.md`.
