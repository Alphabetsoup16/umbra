# hermes-umbra

Use the existing Umbra CLI from Hermes. No background worker or model is required. This integration uses Python's standard library and the installed CLI at `~/.local/bin/umbra`. It inherits the CLI's runtime and platform requirements.

## Standalone

1. Copy the `hermes-umbra` directory to the selected Hermes profile's `plugins` directory.
2. Create a private `umbra.json` in the profile root (`$HERMES_HOME`, default `~/.hermes`). Use mode 0600, absolute real Git checkout roots and short aliases.
3. Enable the plugin and toolset `hermes-umbra` in that profile. Start a new session. Ask where a symbol is defined in the named alias.

```json
{"repositories":{"demo":"/absolute/path/to/checkout"}}
```

No configuration means no registered tools. The adapter registers `umbra_search` (code, similar and failed-check evidence), `repo_map`, `repo_symbol` and `umbra_status`. Single-repository turns can supply local task hints and reader presence. The status and event commands use Umbra's local coordination database. Disable event reporting with `UMBRA_COORD=off`. This does not disable explicit code lookups. The configured CLI and checkout must be trusted. Agents cannot set either through a tool call.

## Embedded

Hosts that already own workflow and approval hooks should load this package once, create a `Client` from their private alias-to-Path mapping and register its `tools()` descriptors through their existing handlers. Forward SessionStart and Stop through `activity()` once. Do not enable standalone registration alongside the embedded integration. A host can supply its own scoped history and why callbacks. The `lessons` module provides bounded local storage for host-approved corrections. It registers no note-writing tool. Keep note policy, credentials, reviewer selection, verification and human approvals in the host.

Treat locations and checkpoints as local observations. Never send them automatically. No tool grants test trust, runs tests, applies edits or approves a review.
