# Umbra

Managed projects can receive brief pattern hints after enough local evidence. The client may send these counts and categories to its model provider. Use `umbra predict --shadow` for silent learning across this data home. Trace edits to their original turns and explore earlier versions without moving your branch.

## Storage
- **Database:** `~/.local/share/umbra/history/state.sqlite` (`edit_provenance` and `turn_checkpoints` tables)
- **Hot-path spool:** `~/.local/share/umbra/spool.jsonl` (drained into SQLite on `Stop` and before CLI queries)
- **Shadow Git refs:** `refs/umbra/checkpoint/<opaque-id>` inside each Git repository (never touches `HEAD`, branches, or `git status`)

## CLI (`~/.local/bin/umbra`)
- `umbra why <file>` — see which session, harness, and prompt edited a file
- `umbra search <term>` — rank code, with optional `--similar`, `--evidence` or explicit `--history`
- `umbra transcript <path> --step <N>` — inspect a bounded slice of a transcript
- `umbra checkpoints` / `diff-turn` / `rewind [--apply]` / `fork` — inspect, restore, or branch from any turn checkpoint
- `umbra stats` / `prune --days 30` — inspect counts or clean up old checkpoints

## Paired Codex Setup
Codex hooks live in `~/.codex/hooks.json` and its companion skill is at `~/.codex/skills/umbra/SKILL.md`, writing to the exact same SQLite store.
