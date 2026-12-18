![Umbra — Give your agent intuition.](docs/umbra.svg)

# Personalized prediction for coding agents

When a test fails, will your agent inspect a caller, edit the code or run another check? Umbra learns from the steps it can observe in your Git projects, predicts what comes next and checks its forecast against what happens.

**Developer preview · Apple Silicon macOS · Apache 2.0**

Predict runs locally in shadow mode. It never acts on a forecast. You can already trace changes, recover earlier work and see which forecasts beat a simple baseline.

| I want to… | Start here |
| --- | --- |
| See a prediction match or miss | [Play the offline demo](docs/demo.md) |
| Try Umbra without connecting an agent | [Run a local code lookup](#try-it) |
| Understand what stays on my machine | [Storage, retention and removal](docs/privacy.md) |
| Connect a client or troubleshoot setup | [Check the installation](#connect-your-agent) |
| Evaluate prediction quality | [Read your first report](#see-what-umbra-can-measure) |
| Get help or suggest a change | [Choose an issue form](#get-help-or-share-an-idea) |

## One failure, three different questions

A test fails in `invoice_test.go`. You usually open the caller next. Today you’ve asked for a diagnosis before anyone edits code.

![Illustrative trace. After a test failure Umbra forecasts a read. A later inspection matches. Whether the file helped is still unknown.](docs/prediction.svg)

- **What happened?** The agent inspected the caller. The predicted action matched.
- **What worked?** A passing recheck would verify that particular check. It still couldn’t tell us whether the inspection saved time.
- **What did you want?** “Diagnose first” applies to this task. Repeated behavior alone can’t grant permission to edit.

Umbra keeps these observations separate. It can also stay silent when the evidence is thin. [See the evaluation protocol](docs/predict-roadmap.md).

## Try it

Start in a reviewed source checkout on an Apple Silicon Mac with Git, Apple command line tools and stable Rust. Cargo downloads the locked crates on the first build. No model, account or agent is required.

```sh
cargo build --release --locked
./target/release/umbra-native --version
./target/release/umbra-native symbol snapshot
```

Look for the definition in [recovery.rs](native/recovery.rs) and the call in [lifecycle.rs](native/lifecycle.rs). Stop here for a local lookup. No hooks have been installed.

To test and install an executable for daily use, add rustfmt, Clippy, Node.js 22.13+ and Python 3.11+ with SQLite, then run the following from a trusted Git checkout. The installer leaves agent settings alone.

```sh
python3 -IB scripts/native.py --install
```

[Installation options and troubleshooting](docs/guide.md#installation) · [Optional Codex setup plugin](docs/guide.md#codex-setup-plugin)

### Connect your agent

Read the [privacy preview](docs/privacy.md) first. Hooks are account-wide and can retain prompt excerpts, file paths and untracked file contents in Git checkpoints. History uses SQLite. [Import earlier DuckDB history](docs/guide.md#history-and-recovery) only if needed.

```sh
"$HOME/.local/lib/umbra/umbra-native" setup
```

Review every destination. If you want hooks for all detected clients, repeat the command with `--apply`. Use `~/.local/bin/umbra` for the examples below if the launcher is outside your PATH.

Run `umbra doctor --setup` to check installed files. A client must also trust and run its hooks. [Confirm delivery or undo setup](docs/guide.md#host-integration).

| Client | What to expect |
| --- | --- |
| [Codex](integrations/codex/hooks.json) | Review the native hook commands in the client. Start a new thread in the project. |
| [Antigravity](integrations/antigravity/README.md) | Enable the plugin and start a new conversation. |
| [Claude Code](integrations/claude/hooks.json) | Experimental. Review the settings merge and inspect hooks in a new session. Tested with fixtures only. |
| [Hermes](integrations/hermes/README.md) | Connect separately with explicit repository aliases. |

[Replay a three-agent handoff](docs/demo.md) in a disposable repository.

### See what Umbra can measure

After an ordinary agent session, run these in the same Git project.

```sh
umbra predict --stats
umbra predict --readiness
```

Read one project, client and forecast type at a time.

1. **Collection.** Look for your client and eligible events. If the client is missing, check `umbra doctor --setup`, review hook trust and start a fresh thread in a repository with a commit.
2. **Evidence.** Zero graded cases means accuracy is unknown. Let ordinary work accumulate. Keep test fixtures separate.
3. **Value.** Compare with the strongest simple baseline on the same cases. Check how often Umbra made a forecast. Accuracy alone cannot show that a suggestion would have saved time.

[Compare a forecast with a baseline](docs/predict.md#read-a-report) · [Diagnose a missing client](docs/predict.md#diagnosing-a-missing-host)

## Useful while it learns

| When you need to… | Try |
| --- | --- |
| Find related code | `umbra search --similar parseInvoice` |
| Trace the edit that changed a file | `umbra why src/parser.py` |
| Compare a recorded turn | `umbra checkpoints` then `umbra diff-turn <id>` |
| Inspect a recorded failure | `umbra search --evidence` |
| See who is working | `umbra status` |
| Check the impact of a change | `umbra review parseInvoice` |

[Managed editing](docs/guide.md#writers-and-recovery) and [shared tests](docs/guide.md#shared-tests) have separate approvals. Two simultaneous identical approved requests can share one execution. A later request runs again. Forecasts never authorize work.

[See the runtime requirements](docs/guide.md#rust-launcher) for shared tests, optional plugins and history imports.

## Your controls

`umbra predict --off` pauses Predict across this Umbra home. `umbra predict --shadow` resumes silent collection. `umbra predict --forget` removes only this project’s Predict history. The 128 MiB cap applies to Predict alone. [Other stores and removal](docs/privacy.md#what-remains).

## Get help or share an idea

Use **Issues → New issue** to report a bug, ask a question or suggest an improvement. Include a small synthetic example and leave private data out. Pull requests are reserved for invited collaborators and the owner.

For suspected leaks or security problems, [report privately](SECURITY.md#report-privately). Keep sensitive details out of issues and pull requests.

[Operator guide](docs/guide.md) · [Contributing](CONTRIBUTING.md) · [Trust boundaries](TRUST.md) · [Security](SECURITY.md) · [Design](DESIGN.md) · [Logo](docs/mark.svg) · [Apache 2.0](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
