# hermes-umbra

Use the existing Umbra CLI from Hermes. No background worker or model is required. This integration uses Python's standard library and the installed CLI at `~/.local/bin/umbra`. It inherits the CLI's runtime and platform requirements.

## Standalone

1. Create a private `umbra.json` in the profile root (`$HERMES_HOME`, default `~/.hermes`). Use mode 0600, absolute real Git checkout roots and short aliases.
2. Run `umbra setup` to review the detected locations. Use `umbra setup --apply` to install the adapter in configured profiles. Setup skips profiles with an embedded `workspace-evidence` integration and never creates repository aliases.
3. Enable the plugin and toolset `hermes-umbra` in that profile. Start a new session. Ask where a symbol is defined in the named alias.

```json
{"repositories":{"demo":"/absolute/path/to/checkout"}}
```

No configuration means no registered tools. The adapter registers `umbra_search` (code, similar and failed-check evidence), `repo_map`, `repo_symbol` and `umbra_status`. Single-repository turns can supply local task hints and reader presence. The status and event commands use Umbra's local coordination database. Disable event reporting with `UMBRA_COORD=off`. This does not disable explicit code lookups. The configured CLI and checkout must be trusted. Agents cannot set either through a tool call.

## Embedded

Hosts that already own workflow and approval hooks should load this package once, create a `Client` from their private alias-to-Path mapping and register its `tools()` descriptors through their existing handlers. Forward SessionStart and Stop through `activity()` once. Do not enable standalone registration alongside the embedded integration. A host can supply its own scoped history and why callbacks. The `lessons` module provides bounded local storage for host-approved corrections. It registers no note-writing tool. Keep note policy, credentials, reviewer selection, verification and human approvals in the host.

Treat locations and checkpoints as local observations. Never send them automatically. No tool grants test trust, runs tests, applies edits or approves a review.

## Desktop review panel

The optional [Umbra panel](umbra/) works without the agent tools. It has no model hooks, repository grants or background jobs. Use a trusted local Hermes profile. The authenticated dashboard can see activity across **all projects in the OS account's standard Umbra home**, regardless of agent tool aliases. Leave it disabled on shared or remotely exposed gateways.

1. Check that `umbra predict --dashboard --json` returns schema 1. Use the native binary from the same reviewed source revision. An older release may not support this command.
2. Copy the entire `integrations/hermes/umbra` directory into the local profile's `plugins` directory. Enable the `umbra` plugin in that profile and restart its gateway and Desktop.
2. Run `umbra setup` to review the detected locations. Use `umbra setup --apply` to install the adapter in configured profiles. Setup skips profiles with an embedded `workspace-evidence` integration and never creates repository aliases.
3. Enable Umbra under Capabilities → Plugins. Select **Open Umbra** in the command palette. Use **Refresh** for a new snapshot. A cold start with no history needs no setup beyond connecting an agent.

The backend supports a standalone native installation and the standard Homebrew prefixes. It deliberately ignores workspace executables and custom data homes. It uses only the local Hermes runtime and CLI. To remove the panel, disable both halves and remove the profile's `plugins/umbra` directory. The separately installed `hermes-umbra` tool adapter and Umbra data remain in place.

### Reading the panel

- **Decisions** groups changed checkpoints by filename. Expand a category to see a review question and other categories in the latest matching turn. A snapshot can include concurrent or pre-existing work. A filename cannot prove a behavior change, approval or rationale. Use the [local checkpoint workflow](../../docs/guide.md) to inspect the diff.
- **Activity** summarizes observed operations. A client with no events can have missing hooks or simply no activity.
- **Learning** separates direct request signals from linked context. It cannot verify authorship or grant permission.
- **Intuition** shows settled forecasts. In automatic mode it can repeat unexpired forecasts already marked exposed by the CLI. Looking at the panel never exposes a new blind forecast.
- **Performance** reports how many additional actions the selector anticipated compared with repeating the last action, and how many actual changes it caught. Compare the model rows on the same graded trials. Offline replay has separate denominators.

Check outcomes cover all projects for a client. A passing check cannot establish that a particular checkpoint was covered. See the [report contract](../../docs/predict.md#desktop-report).

## File observations

The adapter batches up to 16 operations at turn end. A verified source excerpt or diff with an explicit matching path can count as a read. A file-scoped symbol lookup records search focus separately. The collector checks tracked source paths and stores only project-keyed references in Predict. A directory listing or an ambiguous match provides no file attribution.
