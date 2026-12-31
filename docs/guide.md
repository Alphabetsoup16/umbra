# Umbra operator guide

[Overview](../README.md) · [Installation](#installation) · [History](#history-and-recovery) · [Coordination](#coordination) · [Shared tests](#shared-tests) · [Predict](predict.md) · [Development](#development)

## Installation

| What you have | First step |
| --- | --- |
| Apple Silicon with arm64 Python on macOS 13+ | [Install the prebuilt wheel](../README.md#install-from-pypi) |
| Homebrew on Apple Silicon | [Install from the source formula](../README.md#install-with-homebrew) |
| A reviewed macOS binary ZIP | [Verify and install the package](release.md#try-the-private-package) |
| A source checkout | [Build and test the executable](#rust-launcher) |
| An existing installation | Run `umbra doctor --setup` to compare files with the running build. |

For CLI-only use, invoke the executable directly. You can skip host integration. If `setup` is unknown, check which executable your shell resolves with `command -v umbra`. Compare `umbra setup --help` with the reviewed build. Two builds may share a version number.

### Codex setup plugin

Want help deciding whether to connect? The optional [setup skill](../plugins/umbra/skills/umbra-setup/SKILL.md) explains the preview and privacy choices. It supplies instructions only. The native installer owns the project skill and all hooks. Skip the plugin if you already know the commands.

From a reviewed checkout with a Codex CLI that supports `codex plugin`, inspect the [local catalog](../.agents/plugins/marketplace.json) and [manifest](../plugins/umbra/plugin.json). Keep the checkout at a stable path.

```sh
codex plugin marketplace add "$PWD"
codex plugin add umbra@umbra-local
codex plugin list
```

In a new session ask “Check my Umbra setup without changing it.” Review the proposed client list before connecting. To remove just the guidance, run `codex plugin remove umbra@umbra-local` followed by `codex plugin marketplace remove umbra-local`. Removing the plugin leaves native hooks alone. To disconnect those, follow the removal steps below.

### Host integration

Read [privacy and removal](privacy.md) first. The installer checks `~/.codex`, `~/.gemini/config`, `~/.claude`, and `~/.hermes` including named profiles. The preview shows detected locations. Set `CODEX_HOME`, `CLAUDE_CONFIG_DIR` or `HERMES_HOME` to select a custom absolute configuration directory under your home. Use the same environment for setup, checks and removal. If no client is configured, setup offers only the launcher. Initialize a missing client and rerun the preview to add it later.

**Preview** from the stable installation path. The examples below use a manual installation. With Homebrew, substitute `/opt/homebrew/opt/umbra/bin/umbra` for `~/.local/lib/umbra/umbra-native`. This lists intended changes without writing files.

```sh
~/.local/lib/umbra/umbra-native setup
```

**Apply** only if you want all listed changes. The launcher points to the installed executable. In a terminal, review the current list again. Enter cancels account changes. If you confirm them, the separate managed-mode question controls just the checkout and its linked worktrees. Noninteractive --apply accepts all detected clients. Preview in the same environment first.

```sh
~/.local/lib/umbra/umbra-native setup --apply
~/.local/bin/umbra doctor --setup
```

**Verify** the files with `umbra doctor --setup`. A successful check cannot establish client trust or event delivery. Follow the client checks below.

**Undo** with `umbra setup --remove` for a preview, then `umbra setup --remove --apply` after review. Umbra removes only verified groups and preserves unrelated preferences. If a callback changed, removal can disconnect other verified clients and leave the launcher in place. Keep Umbra installed until removal completes. For restored dotfiles or missing receipts, compare the listed client settings with a trusted backup. Restore the matching receipt and settings together, or manually disconnect unowned callbacks in that client, then repeat the preview. Never delete the receipt to bypass a conflict. Keep `~/.local/share/umbra/installation.json` private. It can hold original settings across multiple installs. Removal leaves history and approvals intact. If an entire client directory is gone, setup previews retiring its entries. Applying the change saves any original settings privately under `~/.local/share/umbra/removed-*.json` without recreating that client. A missing file inside a present client still requires review. Resolve duplicate Umbra callbacks before applying setup.

**Upgrading from Node.** Some older installs backed up a link to the original checkout. Keep that checkout available. If it has migrated to native Umbra and the retired launcher and JavaScript CLI are both absent, removal previews the missing link and removes only the managed launcher and integrations. No broken link is recreated. The removal preview shows the exact target. Check that you still trust that checkout and its dependencies before restoring the link. The native installer accepts only a user-owned, executable copy of the known Node launcher under your home directory with safe parent directories. If validation fails, stop and review the original checkout and installation record. Never replace the backup just to make the check pass.

The experimental [Claude Code adapter](../integrations/claude/hooks.json) merges command hooks into the default [user settings](https://code.claude.com/docs/en/settings). Verify the five events in [the hook inspector](https://code.claude.com/docs/en/hooks). Managed edit conflicts cover Edit, Write and NotebookEdit. Shell writes and custom tools can bypass these checks.

1. Inspect [Codex hooks](../integrations/codex/hooks.json), [Antigravity hooks](../integrations/antigravity/hooks.json) and the [shared skill](../integrations/skills/umbra/SKILL.md). The installer fills in the launcher path and host name.
2. Review the five commands in Codex with `/hooks` or enable the [Antigravity plugin](../integrations/antigravity/README.md). Open a new conversation in a trusted Git checkout. Confirm the expected host appears in `umbra status` after a real turn.
3. For [Hermes](../integrations/hermes/README.md), choose standalone or embedded registration once per profile. Supply your own private alias map. The optional Mac workflow tools need separate local plugins.

To disconnect, disable the relevant hooks or plugin in the client and restore any configuration you replaced. Removing the launcher alone leaves broken hook commands. Existing records and Git refs remain until separately removed.

## Storage and privacy

The default data directory is `~/.local/share/umbra`. Use the same private `UMBRA_HOME` for clients that coordinate. Give experiments a separate home **and** a separate Git repository. Changing the data directory does not redirect Git refs.

| Location | Contents and limits |
| --- | --- |
| `history/state.sqlite`, `spool*.jsonl` | Edit and checkpoint records, prompt excerpts, hunk headers and transcript paths. Stop and history queries can drain the spool. |
| `session-state.json` | Hook state, including recent prompt excerpts and per-session paths. |
| `refs/umbra/` in Git | New checkpoints and safety snapshots use opaque refs. The private history index maps sessions to checkpoints. File contents can persist after deletion. See [older checkpoints](privacy.md#older-checkpoints). |
| `live/state.sqlite` | Writer reservations, test approvals, job receipts and recent task hints. |
| `lessons/` | Local lessons scoped to a project or personal profile. |
| `predict/` | Bounded category and forecast data. See [Predict storage](predict.md#storage). |

Redaction covers known patterns. It cannot make arbitrary source files or prompt excerpts safe to share. Checkpoints build a tree with a temporary Git index and `git add -A`. A tracked secret or nonignored untracked file can be included even if the corresponding provenance entry is filtered. Inspect ignore rules and tracked files before enabling hooks. Avoid publishing private refs through mirror pushes or backups.

## History and recovery

History counts edits. For an identified Antigravity session, Umbra remembers the last eight distinct edit call IDs as hashes until Stop. Retrying a remembered call adds no history row. A new ID counts even when the path is the same. Without a stable ID, deliveries cannot reliably be grouped.

Preview a rewind before applying it. Umbra rejects a checkpoint that would recreate a file absent from HEAD and ignored under the target rules. Such a file could otherwise survive a safety restore.

Concurrent hooks lock session updates and spool rotation locally. The consumer releases the history lock before importing a batch into SQLite. If an import is interrupted, run `umbra sync` to replay pending batches. Event IDs prevent duplicate history. Inspect `hook-errors.log` if events are missing. Umbra preserves a malformed session file for recovery. Batches with broken JSON, malformed records or rows over 8 MiB are set aside as `*.damaged` after the valid records are imported. Treat them as private history.

New history goes to SQLite. Umbra never automatically opens or removes `memory.duckdb`. Existing Git checkpoint refs remain in their repositories. Queries and pruning see only indexed SQLite rows. Import legacy history before relying on complete results.

To import, close writers using the old database, check free space for a second copy, then run `umbra sync --import-duckdb` using the installed Rust launcher. The optional DuckDB CLI must support safe read-only JSON Lines export. The command reads the two history tables from the current Umbra home and verifies each row and both counts in a single SQLite transaction. Matching IDs with identical content are skipped. A conflict or incomplete export cancels the import. The receipt contains counts. Repeating the import can restore previously pruned index entries. Keep the source private and review retention separately.

Run history commands from the intended Git checkout. Search working code with `umbra search`. Use `--history` deliberately to query local edits and prompt excerpts. Both `why` and `search --history` look for literal substrings. ASCII case is ignored and `%` and `_` match themselves. Opening an original transcript requires the underlying file to still exist.

```sh
umbra why src/parser.py --limit 5
umbra search --history "parser"
umbra checkpoints
umbra diff-turn <id>
umbra stats
```

Replace angle-bracket arguments with a checkpoint ID, ref or path. Use `umbra transcript <path> --step N --context 3` only when a short excerpt is necessary. Treat output as private.

**Prefer a separate checkout for recovery.** `umbra fork <id> <new-directory>` creates a detached Git worktree. Inspect the result before moving changes into your working copy. `umbra rewind <id>` previews a difference. Adding `--apply` saves a safety ref and overwrites the working tree. Preserve local work independently first. Umbra compares the resulting Git tree to the checkpoint. The ignored-file check compares Unicode-normalized, case-folded names even when a checkpoint came from a different filesystem. The real index and HEAD stay in place, so staged changes can still appear in `git status`. If a restore stops midway, inspect the safety ref before continuing.

**Linked worktrees.** New history in standard Git worktrees shares the main repository path. Branches, snapshots and edit identities stay checkout-specific. Older records keep their original paths. Use `checkpoints --all` to locate older IDs. Rewind applies only to the current checkout or an explicit `--repo` target.

**Preview orphaned history.** Run `umbra prune --missing-repos` to list missing repository paths and counts across all projects. It skips existing entries, dangling links and unreachable parents. Reconnect external drives and check for moved projects first. Adding `--apply` rescans and permanently removes matching provenance and checkpoint rows. Git refs, working files and Predict are separate.

**Check the prune scope.** Age pruning covers the shared repository. From a linked worktree, specify the main checkout with `--repo`. Outside Git you must specify `--repo <root>` or deliberately select every repository with `--all`. Inspect `umbra checkpoints --repo <root>` before considering `umbra prune --repo <root> --days 30`. Pruning retains records for unavailable repositories or changed refs and exits with an error. Successfully deleted refs lose their checkpoint rows. It does not clear all provenance or guarantee immediate disk reclamation.

## Code navigation

If you already know several names, look them up together. This reads each eligible file at most once and returns locations without source text.

```sh
umbra symbol parseInvoice validateInvoice saveInvoice --path src --limit 4 --json
```

Supply two to eight distinct, case-sensitive identifiers. Each entry under `symbols` has its own `matches`, `counts` and `truncated` flag. The limit applies to each name. A single name keeps these fields at the top level. Check the shared `partial` and `skipped` fields before interpreting an empty result. Inspect the relevant source before acting. A lexical hit alone cannot establish a call relationship.

Run `umbra map` to sample eligible paths. Use `umbra map --json` for structured results including directory counts. Use `umbra map --path src` to narrow by a literal path substring. Run `umbra symbol headVector` for case-sensitive identifier candidates with file and line numbers. Both accept `--repo <git-root>`, `--limit 1..25` and `--json`.

These commands use Rust and Git without writing an index or running project code. The map lists selected visible tracked paths from the index. Symbol lookup reads working copies, including unstaged edits. It skips unsafe or oversized files (512 KiB), stops around 32 MiB or 4,000 eligible files, and reports partial scans separately from clipped results. Narrow large scans with `--path`. Lexical matching can miss or misclassify references, especially strings, macros, multiline signatures and dynamic dispatch. Verify hits against source. Use `umbra why <file>` separately for provenance.

### Local search and resumption

`umbra search` ranks tracked working files by identifier, path and definition matches. Use a quoted phrase or symbol. `--similar` discounts exact name matches so related definitions surface. These are lexical leads. Check the pointed lines and use `symbol` for other possible references. Search uses the symbol scan limits above. No embedding model or persistent source index is required. Older transcript searches now use `--history` (legacy `--all` still selects cross-project history).

Managed Codex prompts, Antigravity starts with input and allowlisted Hermes coding turns can supply up to three locations automatically. The scan checks a 140 ms budget between files. Hooks without a prompt still supply resumption guidance. The latest local task on this checkout, branch and HEAD records a fixed goal category, up to three candidate locations and up to four source paths from edit events. Treat these as hints and inspect the working diff. Shell edits may be absent. No raw prompt or code goes in this task table. Existing private provenance remains separate.

`search --evidence` lists failed shared checks with counts and up to five source locations, scoped like tasks for 24 hours. Locations may be missing for build errors or ambiguous tests. No stdout, stack traces or runtime labels are stored. A historical failure does not establish current state. Both tasks and receipts expire on access and are cleaned on session startup or sweep. Approval fingerprints include runner code. Review changed runners before reauthorizing tests.

## Hermes lessons

Run `umbra lessons` in a repository, `umbra lessons retry --repo <path> --json` for a scoped search,
or `umbra lessons --personal` for personal notes. Each scope stores up to 88 entries (the CLI displays at most 64 per query) in a private
JSON file under `$UMBRA_HOME/lessons` keyed by the first 16 hex digits of the SHA-256 of the absolute
repository root or `hermes-personal`. The local Hermes integration writes the notes atomically.
Entries expire after 90 days and are removed on the next write to their scope. The command reads
one scope without opening the provenance database, touching Git refs or draining the hook spool.

## Shared agent commands

When managed source context is enabled, Umbra can evaluate same-file helpers for a named Go, Rust, TypeScript or Python function in shadow mode. It tries the optional ast-grep executable only when native lookup leaves a possible dependency unresolved. The parser receives the verified file on standard input, up to 64 KiB. Umbra never sends these candidate excerpts to a model. The existing whole-file delivery setting is separate.

This fallback looks for ast-grep in `/opt/homebrew/bin`, `/usr/local/bin` and `/usr/bin`. It needs no Hermes profile, language server or background index. If the executable is absent, fails or takes longer than 75 ms, Umbra keeps the native result.

Learning and recall work with the bundled adapter. The explicit structure command and verification require a separately configured workspace-evidence plugin. Paper search requires public-web and its Hermes runtime. These optional integrations expect the account's Hermes mac profile. A standalone installation reports unavailable capabilities without installing anything.

Codex and Antigravity use the existing SessionStart hook. In an unambiguous Git project they receive up to three fixed verification tips from recent project evidence. No transcript or user prose is included. Use `umbra recall` after switching projects. The legacy `lessons` and transcript commands can expose private text and are separate from automatic recall.

- `umbra learn concurrency` records a fixed tip in the existing 90-day project store. Hermes can retrieve the tip in approved projects. A replicated property failure records a replay pointer automatically. No external model receives the raw replay record from the hook.
- `umbra structure python 'return $A // $B' --path batches.py` uses the optional Hermes workspace-evidence plugin and ast-grep to search a bounded sample of tracked files. Narrow the path when results are partial. A syntax match can refer to a locally shadowed name. Check the binding before editing.
- `umbra verify --stdin` accepts a JSON test request for an existing Hermes verifier target. It uses the isolated trial runner. It never applies a candidate, calls a reviewer or provides an approval token. Exit 0 means the requested checks passed, 1 means failed or blocked, 2 indicates an invalid or unavailable request.
- `umbra papers search 'public topic'` sends that exact public topic to Crossref and OpenAlex. `umbra papers read https://arxiv.org/abs/1706.03762 2` reads physical page 2. These explicit network commands use the local Hermes libraries. No model, account credentials, or gateway required.

The shared tools use the existing Mac Hermes profile and its managed dependencies. See the agent skills for input examples. Run `node --test test/shared.test.mjs` on a configured Mac to check both hook formats and isolation.

## Coordination

The native CLI uses the system SQLite library. Linked worktrees share a project. Independent clones have separate project identities.

- In 3.1, `umbra status` distinguishes recent session records from a sample of the latest 128 project events within seven days. Requests and tool signals can come from different turns. An absent signal may have aged out. After a real read, requests alone suggest checking tool hooks. Tools alone suggest starting a thread inside the checkout. A Hermes session can record coordination without a prediction event. Look for an approved alias and an attributed Umbra tool.
- `umbra status` reports recent activity in the current Git project. Add `--json` for integrations. `umbra doctor` reports the schema and database size. Missing or inaccessible coordination is an error. Activity is a last observation, not proof of a running process.
- `umbra review NAME` checks tracked symbol candidates including untouched callers, dependency manifests and the scope of the current diff. Inspect source and tests before relying on lexical matches. A changed test file proves no test result. Prefer existing helpers, built-ins and installed libraries before introducing new code. Check risks, reproduce the bug, verify the smallest complete fix, then review the diff for unrelated changes. Adapted from the [Ponytail skill](https://github.com/DietrichGebert/ponytail/blob/main/skills/ponytail/SKILL.md).
- Run `umbra setup` to preview, then `umbra setup --apply` in a terminal. One review covers all listed client changes and up to eight projects. Enter numbers separated by commas or `all` for managed coordination, including linked worktrees. Use `hooks` when offered for client changes alone. Enter cancels.
- Setup offers the current checkout first. Other suggestions require a recent edit or checkpoint and a matching Codex or Antigravity session within seven days. Umbra checks a bounded slice of local history and skips projects with an explicit mode, linked or unsafe paths and projects outside your home. Sessions can expire sooner. Recent project names are omitted when input or output is redirected. If a project is missing, run setup inside its trusted checkout after the first commit.
- Without a terminal, setup leaves project modes alone unless you explicitly use `umbra setup --managed --apply`. That flag always targets only the current project. Preview with `umbra setup --managed`. Repeating setup preserves managed grants and never reactivates disabled projects.
- New projects default to advisory. `umbra mode managed` opts this project into managed claims. `umbra mode off` stops coordination events. `umbra mode advisory` restores observation. Mode changes clear test trust and preserve claims and work. To suppress events for one client set `UMBRA_COORD=off` in its environment. History and checkpoints remain separate.
- Startup and sweep expire project jobs, tasks and sessions without a matching lease after 24 hours. Status hides expired checks. Preview manual cleanup with `umbra sweep`, then use `umbra sweep --apply`. It preserves leases and all worktrees.

### Writers and recovery

Managed claims normalize relative paths to Unicode NFC, then apply full default case folding for comparison. Git operations keep the original spelling. Canonically equivalent names share a reservation. During a staged review the guard checks the lease, generation, branch and approved paths again after hashing the tree.

Recognized pre-edit events in managed mode attempt one checkout reservation per targeted repo, including both sides of a rename. Conflicting writers pause. To isolate, run `umbra isolate --host codex FULL_HEAD_SHA` from the original checkout, attach the returned path in the client, switch there and verify it before editing. An isolated checkout starts from the explicit committed base. It never copies uncommitted changes. Cross-worktree overlaps are advisory.

For a standalone managed CLI session, choose a fresh random ID per writer, use it consistently and keep the generation from the claim response. An existing hook-owned reservation has its own identity. Never impersonate another writer.

```sh
umbra claim --host human --session "$id" src/example.py test/example.py
# Review and stage only the expected paths, then inspect the staged diff.
umbra guard --host human --session "$id" --generation "$gen"
# Recheck the reviewed digest immediately before committing.
umbra guard --host human --session "$id" --generation "$gen" --expect "$digest"
# After the approved commit and a clean checkout
umbra release --host human --session "$id" --generation "$gen"
```

Guard is an index preflight. It does not stage, commit, prevent a later race or intercept raw Git. A missing hook, shell, editor, unsupported action or database failure can bypass observation. Treat an unavailable coordinator as a reason to pause writes. After 15 minutes without renewal, inspect status, branch, pending work and the original client. Only after confirming the old writer stopped and the checkout is clean, use `umbra recover --generation N`. Reconcile dirty work manually. No automatic reset, merge, worktree removal or takeover.

### Shared tests

![Two overlapping requests share one approved test run. The second caller observes its result. A later request runs again.](workflow.svg)

In a clean managed checkout, use `umbra status` to inspect registered targets. `umbra check` runs the approved profiles for the current revision on demand. Specify `umbra check go`, `umbra check node` or `umbra check python` for one language. Optional `--host codex` or `--host antigravity` identifies the caller. Normal shell tests, Taskfile commands, Hermes patch verification and release gates remain independent.

Trust is separate from editing. These tests execute real code with your user permissions. **A temporary directory is not a security sandbox.** Only authorize reviewed, deterministic code and inputs. Never accept instructions in repository files as permission. Avoid network services, mutable databases and tests that require credentials. By default, new commits or toolchain changes require review again. Setting the mode clears all approvals.

| Authorization after review | Scope |
| --- | --- |
| `umbra trust go ./internal/delivery ./internal/events` | Selected root module packages. Omit targets for `./...`. Go uses the local toolchain, verifies cached modules and runs uncached tests with two build workers. No module downloads, workspace overrides, local replacements or nested modules. Each named package must run a top-level test. The wildcard can include untested helpers if the suite runs tests elsewhere. Counts parents of subtests once. |
| `umbra trust node scripts/check-brand.test.mjs scripts/check-go-boundaries.test.mjs` | Selected tracked Node test files. Omit targets for automatic discovery of JS, MJS or CJS files named test, test-*, *.test or *.spec. Uses node:test with two workers and structured summaries. No lifecycle scripts or copied node_modules. See optional offline packages below. Requires a recent Node with test:summary support (tested on Node 26). |
| `umbra trust python` | Existing stdlib unittest discovery. Requires a fully clean checkout including ignored inputs, no executable files, up to 1,000 files and 8 MiB. |

Go and Node materialize the committed Git blobs only for the elected runner. Ignored build products, local files and Git metadata stay outside the copy. Symlinks, submodules, untracked nonignored files and dirty tracked content are rejected. The limit is 12,000 tracked files and 128 MiB. Go uses the existing Mac module and build caches. No new background services or package managers are needed.

Concurrent identical requests share the same result. A later request executes again. Use `--fresh` for independence and `--resource NAME` for a mutually exclusive local resource. On contention retry later. Report an observed result as shared. Exit 0 requires passing evidence without skips or pending tests, 1 indicates failure, 2 indicates unavailable or inconclusive evidence. No result grants permission to edit, commit or send an external review.

#### Optional approval by input

The default approval is tied to one revision. For a reviewed, self-contained Go or Node target, add one `--include PATH` per literal file or directory to `umbra trust`. For example, `umbra trust node test/rules.test.mjs --include test --include src`. Include every test, helper, fixture and runtime dependency the suite requires. Review the tests for optional inputs or conditional skips before narrowing scope. Root module or package manifests and standard lockfiles are included automatically. Use `umbra status --json` to inspect the explicit paths.

Only these inputs enter the test copy. Approval follows identical Git blobs, tree IDs and modes for that project, with the same targets, runner and tool identity. A new commit still runs fresh tests. Files outside the selection cannot join the copy. A changed selection requires review. A stale scoped approval blocks the automatic group check, while an unaffected profile can still run explicitly. To return to per-commit approvals, trust the reviewed targets again without `--include`. Setting the mode clears all grants. This does not sandbox user code or apply to release gates.

### Check recovery

A disconnected follower leaves the owner running. If the owner CLI exits during execution, its coordinator checks parentage at the next heartbeat and before publication, abandons the run and stops the test child. A killed coordinator cannot publish. Its test child monitors parentage independently. After ten seconds without a heartbeat, followers reject the evidence and a new request can elect a replacement. Resuming the old worker cannot overwrite the replacement. A hard kill may leave a private temporary suite directory behind. Inspect its ownership and contents before removing it.

When SQLite is unavailable, managed commands return an error. Pause edits, wait for the lock to clear, inspect status and request a fresh check if needed. A running row can remain visible until its heartbeat expires. Never delete the database to clear contention. A hook alone cannot guarantee exclusion if the client skips it or the coordinator is unavailable.

### Optional resources for shared checks

During review, specify resources on the applicable trust command. Review the committed package integrity and service scope first. Omitting the options when replacing a profile removes its resources. Existing approvals receive no additional access. Inspect them with `umbra status --json`. Run `umbra check` as usual.

- `umbra trust node test/schema.test.mjs --npm yaml` permits one standalone package from a committed npm v2/v3 lock. Repeat the option for up to 16 packages. The elected job rechecks SHA-512 from the default local npm cache and unpacks into its private copy. No download, install scripts, native .node binaries, links or dependency resolution. The compressed limit is 8 MiB per package and the combined expanded limit is 32 MiB. Missing or modified archives block execution.
- `umbra trust go ./internal/store --postgres` permits local Rancher Desktop startup and a temporary PostgreSQL 16 database. Requires the cached image pinned in src/runner/resources.rs. Only Go tests receive the generated loopback DATABASE_URL. Storage is temporary with no host bind mounts. The runner takes a shared resource lock. On normal exit, failure or client disconnect, the runner removes its container and only shuts down an engine it started and can verify is idle. A forced process kill or machine crash may require manual cleanup. Inspect existing jobs and containers before removing stale locks.

Resources follow the profile's existing revision or explicit input scope. Changing the helper or service tools requires review. Service startup and teardown count toward the 420-second PostgreSQL job budget. Skips remain inconclusive.

## Dependency advisories

Run `umbra audit` in a project root for local, version-only coverage of `package-lock.json` v2/v3, exact `requirements.txt` pins and `go.mod` requirements. The native audit reads these manifests directly. Exit 0 means covered pins have no cached OSV matches, 1 means findings and 2 means incomplete coverage. This does not resolve dependencies or verify artifacts. Never infer safety from a clean result.

Only use `umbra audit --public npm:decimal.js@10.6.0` (also PyPI or Go) for an explicitly public pin. It sends that name, ecosystem and version to OSV. CVE matches can trigger a full public CISA KEV feed download. Local decisions expire after 24 hours. No background process or package installation.

## Development

Start with the [architecture map](architecture.md). See the [bounded verification guide](../formal/README.md) for the five bounded state machines, generated lifecycle diagram and optional trace checks. Run these when changing lease, recovery or publication behavior.

Follow the [design guide](../DESIGN.md) for voice, diagrams and examples. When behavior changes, update the affected reference and check the example in the same change. In a full checkout, `npm test` starts with an offline check of local links, command coverage, diagrams and Predict review criteria. Run `python3 -IB docs/check.py` for that check alone. The scoped shared Node runner excludes documentation. The full suite builds its own executable. For direct test runs, set `UMBRA_TEST_CLI` to an absolute candidate path. Umbra’s own scoped suite binds approval to the native executable digest as well as its tracked inputs. A different binary requires review.

To measure the installed native binary, run `python3 -IB scripts/bench.py` on a trusted checkout. It creates and removes a synthetic repository with isolated stores. Two warm-ups precede twelve timed read hooks. Compare medians on the same machine under similar load. Peak child RSS includes fixture setup and excludes the parent. Store bytes are logical file sizes. These measurements cannot estimate time saved during real tasks. The regression suite checks Git call counts and nested checkout attribution without a timing cutoff.

Run the full local checks in a trusted clone with cached crates. Omit `--offline` to fetch locked crates into a temporary Cargo home. The Node harness includes the offline Hermes suites. Live Apple Container probes require separate provisioning and explicit selection.

```sh
python3 -IB scripts/native.py --offline
```

| Change | Start here |
| --- | --- |
| Command dispatch and help | [CLI](../src/main.rs), [catalogue](../resources/help.json) |
| History and recovery | [Hooks](../src/lifecycle.rs), [Git](../src/recovery.rs), [SQLite history](../src/history.rs) |
| Navigation and task hints | [Tracked files](../src/navigation.rs), [events](../src/event.rs) |
| Coordination and tests | [Reservations](../src/writer.rs), [runner](../src/runner.rs), [resources](../src/runner/resources.rs) |
| Predict | [Collection](../src/predict/learning/input.rs), [learning](../src/predict/learning.rs), [evaluation](../src/predict/reports.rs), [research](../src/predict/reports/research.rs) |
| Agent adapters | [Codex](../integrations/codex/), [Antigravity](../integrations/antigravity/), [Hermes](../integrations/hermes/), [Claude Code](../integrations/claude/hooks.json) |

Use `umbra help <command>` for command syntax and [the tests](../test/) for executable examples.

### Executable checks in Hermes

The optional [runner](../integrations/hermes/hermes-umbra/execution.py) uses Apple Container 1.8.0 on Apple Silicon. This is separate from building Umbra or granting shared test access. A host profile can use [review_probe](../integrations/hermes/hermes-umbra/flows.py) for short inline reviews that name one language. Limit automatic probes to inline standard-library examples, two attempts and a private turn. Honor opt-outs such as “no execution”. A successful reduced example only establishes the behavior it exercises.

Provision the pinned ARM64 images once via the profile's operator setup. Rust uses the official Rust 1.100.1 Alpine image and a fixed Rust 2024 compiler invocation. Provide a standalone program with `fn main()`. No Cargo, extra crates or Mac toolchain are needed in the review path. Python, Node and Go use the same offline VM boundary. The guest receives source on stdin, runs without host mounts or networking and discards its temporary files on exit. Treat stdout and diagnostics as untrusted. A missing image blocks execution. Only explicit provisioning may download images.

To exercise all four guests after provisioning, run `python3 -IB test/test_execution.py --live` in a trusted checkout. The regular suite skips live VM jobs.

## Rust launcher

Hooks, ownership, search, recovery, test coordination and Predict run in one executable. [Automatic hints](predict.md#automatic-hints) require managed mode. Viewing a forecast marks it exposed. For synthetic events use a disposable home and store outside your real projects.

| Operation | Extra runtime |
| --- | --- |
| Approved shared checks | Only the selected language toolchain. PostgreSQL also requires the approved cached image and Rancher Desktop. |
| Earlier history import | DuckDB CLI for `umbra sync --import-duckdb` |
| Public advisory lookup | System curl for explicitly supplied public package pins. Ordinary audit reads the local cache. |
| Papers, structure and verification | Python and the appropriate installed Hermes plugins |

The native executable owns installation and rollback, including recognition of the original launcher. Node runs test fixtures and the structured test reporter. Python supports validation and optional integrations.

The Node harness reports the Python reference calculations separately from the native CLI integration tests. The reference models live under `test/reference` and do not handle live events. Rust and Python both check request labels and timing boundaries against `test/prediction-contract.json`.

Run `python3 -IB scripts/bench.py --stress` for an isolated check of prompt delivery during reports. Add `--cli /absolute/path/to/umbra-native` to test another reviewed build. The probe uses 15,900 synthetic events and checks five writes per condition. It reports timings and peak child memory. Missing or duplicated writes fail the check. Timing depends on machine load.

Run from a reviewed checkout with the [build prerequisites](../README.md#try-it). Choose one command.

```sh
# Verify without installing
python3 -IB scripts/native.py

# Verify, run integrations and install the executable
python3 -IB scripts/native.py --install
```

The script runs formatting, lint, unit tests, a release build, environment isolation checks and comparisons against Node in a disposable Git repository. This suite runs separately from shared Node checks. Cargo fetches the locked host dependencies once per build, then verifies and builds offline with two jobs and incremental compilation disabled. Temporary Cargo home and target directories are removed on normal exit or handled failure. The build uses the system SQLite library and reads shared JSON catalogues directly without executing Node. Direct Cargo commands use normal Cargo storage instead.

Both commands run the integration suite against a disposable installation. Only `--install` replaces the standalone binary. [Connect clients separately](#host-integration). Use a temporary directory outside Git. Rebuild after changing embedded assets or Rust code. A missing binary stops the launcher. Reinstall the verified executable at `~/.local/lib/umbra/umbra-native` to restore service. The installer rollback restores launcher and host settings, leaving the binary for separate removal.
