# Privacy before installation

[Overview](../README.md) · [Data locations](guide.md#storage-and-privacy) · [Pilot](alpha.md)

## Optional source sharing

`umbra predict --context-on` can send complete, explicitly named files to
a connected agent and its model provider in this managed project, including
linked worktrees. Review the [limits and revocation steps](predict.md#source-context)
before enabling it. This feature is separate from automatic pattern hints.

With that grant, Umbra may inspect nearby tracked Go, TypeScript and Rust files
locally to test which dependencies a request might need. Discovered code never
enters the agent response. The comparison uses project-keyed file identifiers,
sizes and read flags in the active stream. Revocation clears those probes and
recent read keys. Closed-turn counters and explicit per-turn token totals use
the bounded local reporting window. [Read the measurement limits](predict.md#turn-accounting-and-adaptive-routing).

## Choose the smallest scope

| Choice | What changes |
| --- | --- |
| Run the README symbol example | Local lookup in this checkout. No new agent integration. |
| Preview installation | Prints intended destinations. No files are installed. |
| Install detected clients | Adds an account launcher and client hooks and skills. Hooks can run in other projects opened with those clients. |
| Detect Claude Code | Merges hooks into `~/.claude/settings.json`. The local rollback record can contain the full previous settings. Keep it private. |
| Configure Hermes separately | Only configured aliases are exposed by the adapter. Review the host’s own storage and model provider. |
| Approve managed checks separately | Runs repository code with your account permissions. A temporary checkout is not a network sandbox. |

A local CLI cannot control what another agent sends to its provider. Context returned to an agent may enter that conversation. Use a separate account if the client can also open sensitive projects. Read the [security policy](../SECURITY.md).

## What remains

| Data | Retention and control |
| --- | --- |
| Predict | Local categories, keyed identifiers, labels and scores. Unbound diagnostics store only a UTC day, host, reason code and counter across projects. Reports cover seven UTC days. The next intake prunes older buckets. Pausing or forgetting any project clears these shared counters. Active streams expire after an hour, episodes after seven days and patterns after 90 days. Numeric model checkpoints stay inside Predict, one per project, with at most 128 checkpoints. They expire after seven days of inactivity. Forgetting a project also removes its checkpoint. Bounded reclamation runs on access. [128 MiB budget and caveats](predict.md#storage). |
| History and hook state | Prompt excerpts, file names, paths to transcripts, edits and session data can persist in the data directory. The installation backup can contain unrelated settings. No global Predict cap or expiry covers these. |
| Git checkpoints | New snapshots use random ref names, fixed messages and a generic Git identity. Trees may retain tracked and nonignored untracked contents. Parent history, file content and timestamps can still identify people. Avoid mirror pushes. [Review and prune](guide.md#history-and-recovery) per repository. Removing refs does not immediately erase Git objects or backups. |
| Coordination and lessons | Local claims, receipts, grants and lessons have separate lifecycles. Review the [operator guide](guide.md#storage-and-privacy). |

Predict computes forecasts without a remote model or network calls. Automatic assistance can add a category and aggregate counts to a managed agent conversation. That client may send them to its provider. Hints contain no paths, code or prompt text. Run `umbra predict --shadow` before connecting to keep forecasts silent. Switching to shadow or off also revokes source grants across this Umbra home. Explicit public paper searches and dependency advisory requests can send query terms or package information. Do not submit private names. Redaction is best effort.

## Older checkpoints

Older Git ref names can contain session IDs. Older commit messages can include prompt excerpts, and commits can carry the user’s Git identity. Upgrading leaves those objects and any backups untouched. A new safety snapshot taken during recovery does not copy an old ref name into its message. Never publish a mirror of a development checkout.

New history is stored in `history/state.sqlite`. The optional [legacy import](guide.md#history-and-recovery) leaves `memory.duckdb` in place. Include both files when reviewing local retention. Local history still indexes session IDs and prompt excerpts for lookup. Pausing or forgetting Predict does not stop checkpoint creation. To stop recording, disable the client hooks. Review the [retention and prune limits](guide.md#history-and-recovery) before removing history.

## How to leave

1. Pause Predict across this data home with `umbra predict --off`. Other history hooks remain active. For project-specific deletion run `umbra predict --forget` from the intended checkout. Verify the result. This does not clear checkpoints, host transcripts, settings or all database pages.
2. Stop agent sessions and disable the integrations in each client. Inspect history and any required [checkpoint cleanup](guide.md#history-and-recovery) while the CLI is available.
3. Run `umbra setup --remove`. Verify the list before running `umbra setup --remove --apply`. Remove the executable only after disconnecting. Changed destinations require manual review. Disconnect Hermes separately. Check there are no stale hook commands.
4. Inspect the private [data directory](guide.md#storage-and-privacy) and backups. Remove only data you own and no longer need after all clients have stopped. Removing a shared home affects other projects and their approvals. Client transcripts have separate controls.
