![Umbra — Give your agent intuition.](docs/umbra.svg)

# Umbra · Local workflow prediction for coding agents

Umbra is a Rust CLI that learns how you work in Git with **OpenAI Codex** and **Google Antigravity**. It predicts the next step, checks what actually happened and keeps a local history you can inspect.

When a test fails, do you usually open the caller or edit the implementation? Run `umbra demo` to see a prediction match. Try `umbra demo --edit` to see the same prediction miss. Both examples use sample data.

**[Install on Apple Silicon](#try-it) · [Play the demo](https://alphabetsoup16.github.io/umbra/#demo) · [Latest release](https://github.com/Alphabetsoup16/umbra/releases/latest) · Apache 2.0**

- **Explore a repository now.** [Find a symbol](#locate-a-symbol-without-connecting-an-agent) without connecting an agent.
- **Learn from your work.** [Connect your agent](#connect-your-agent) and choose managed mode in a trusted project. Umbra offers automatic hints once a pattern qualifies. Check progress with `umbra status`.
- **Check the evidence.** Run `umbra predict --summary` to compare observed reads with proposed context. Overlap alone doesn’t prove savings. [Adaptive routing](docs/predict.md#turn-accounting-and-adaptive-routing) stays in shadow. Sharing source requires explicit project consent and named files.

[Public roadmap](ROADMAP.md) · [First-week feedback](https://github.com/Alphabetsoup16/umbra/issues/new?template=feedback.yml)

| I want to… | Start here |
| --- | --- |
| See a prediction match or miss | [Play the offline demo](docs/demo.md) |
| Try Umbra without connecting an agent | [Install with Homebrew](#install-with-homebrew) · [Run a local lookup](#locate-a-symbol-without-connecting-an-agent) |
| Understand what stays on my machine | [Storage, retention and removal](docs/privacy.md) |
| Connect a client or troubleshoot setup | [Check the installation](#connect-your-agent) |
| Review changes in Hermes Desktop | [Set up the read-only panel](integrations/hermes/README.md) using the CLI built from this branch |
| Test how attribution handles ambiguous replies | [Run the offline challenge](docs/predict.md#offline-attribution-challenge) with synthetic examples |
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

**First visit?** Pick one installer below. Run `umbra demo` to see a match, then `umbra demo --edit` to see a miss. Both use invented data. For a real result today, [locate a function in your project](#locate-a-symbol-without-connecting-an-agent). To try learning, [connect your agent](#connect-your-agent) and [check the first session](#verify-your-first-session).

### Install from PyPI

The [umbra-cli wheel](https://pypi.org/project/umbra-cli/) contains the native executable for Apple Silicon Macs running macOS 13 or later. Use an arm64 Python and Git. Choose one installation method. Neither installer connects agents automatically.

```sh
python3 -m venv "$HOME/.local/share/umbra-cli"
source "$HOME/.local/share/umbra-cli/bin/activate"
python -m pip install --only-binary=:all: --upgrade umbra-cli
umbra --version
umbra demo
```

In a new terminal, reactivate with `source "$HOME/.local/share/umbra-cli/bin/activate"` or use `~/.local/share/umbra-cli/bin/umbra` directly. Agent hooks keep working after deactivation. [Upgrade or remove the Python installation](docs/release.md#python-installation).

### Install with Homebrew

On an Apple Silicon Mac with Git and Apple command line tools, Homebrew builds Umbra from the checksummed source release using Rust. Installation leaves your agent settings alone.

```sh
brew install alphabetsoup16/tap/umbra
umbra --version
```

If Homebrew reports an **untrusted tap**, review the [formula](https://github.com/Alphabetsoup16/homebrew-tap/blob/main/Formula/umbra.rb). If you trust it, run `brew trust --formula alphabetsoup16/tap/umbra` and repeat the install. This limits trust to Umbra.

Check the formula version before installing. Homebrew can lag behind PyPI. To build a published version yourself, use the [source ZIP and checksum](https://github.com/Alphabetsoup16/umbra/releases/latest). The [Compact model card](MODEL_CARD.md) covers the embedded weights, limits and evaluation. [Shadow comparisons](docs/predict.md#frozen-public-gru) measure predictions without sending experimental suggestions. [Task context replay](docs/predict.md#does-task-context-help) compares personalized rankings with the same model on fresh sessions.

### Upgrade an existing installation

On builds with the update command, run `umbra update` to upgrade the active installation. Use `umbra update --check` for a read-only preview. Already current or ahead? Umbra keeps your build. There are no background checks.

Homebrew uses the official Umbra tap. The dedicated Python environment uses pip. Standalone Apple Silicon installations use the native executable from the SHA-256 checked PyPI wheel. An upgrade replaces local executable customizations. [See update checks and recovery](docs/release.md#updating-the-cli).

**On 6.1.0 and earlier**, use the [Python upgrade instructions](docs/release.md#python-installation), a reviewed standalone build, or the Homebrew commands below. Keep your existing installation method. Mixing Homebrew and a standalone copy can leave your shell and your agents using different versions.

```sh
brew update
brew upgrade alphabetsoup16/tap/umbra
umbra --version
```

If you connected an agent, run `umbra setup` to review changes, then check `umbra doctor --setup` and start a fresh thread. If the version looks wrong, compare `type -a umbra` with `/opt/homebrew/opt/umbra/bin/umbra --version`.

**Upgrades preserve your Predict setting.** To enable [automatic hints](docs/predict.md#automatic-hints), run `umbra predict --auto` inside a Git project. The setting covers managed projects in this data home. Check `umbra status` for progress. Use `umbra predict --shadow` to return to silent learning.

### Try a prediction

Run `umbra demo` anywhere. A check fails and Umbra predicts a read. Run `umbra demo --edit` to change the outcome while holding the forecast fixed. The example uses no account, model or project data.

For the interactive version, [open the offline demo](docs/demo.md).

### Locate a symbol without connecting an agent

In a trusted Git checkout with at least one commit, replace `snapshot` with a function you know. No model, account or hooks are required.

```sh
umbra symbol snapshot
```

In Umbra’s own Git checkout, look for the definition in [recovery.rs](src/recovery.rs) and the call in [lifecycle.rs](src/lifecycle.rs). The release ZIP has no Git history.

<details>
<summary>Build and test from a Git checkout</summary>

See the [architecture map](docs/architecture.md) for module boundaries and verification. With stable Rust installed, run `cargo build --release --locked`. The first build downloads the locked crates. Try `./target/release/umbra-native symbol snapshot` from the checkout.

For a daily installation from source, add rustfmt, Clippy, Node.js 22.13+ and Python 3.11+ with SQLite. Run `python3 -IB scripts/native.py --install` from the reviewed checkout. This tests and installs the executable. Use `~/.local/lib/umbra/umbra-native` in place of `umbra` for setup. Choose one installation method to avoid conflicting launchers.

</details>

### Connect your agent

Read [what stays on your machine](docs/privacy.md) before connecting. Hooks are **account-wide** and can retain prompt excerpts, file paths and untracked file contents in Git checkpoints. A qualified hint can enter the conversation and reach the client’s model provider. [Review the controls](docs/predict.md#automatic-hints).

Run this inside a trusted Git checkout with a commit to include it on your first day. Use `umbra setup --check` for a read-only preview.

```sh
umbra setup
```

In a terminal, review **all listed account-wide changes** and choose projects in one step. Umbra can suggest recent Codex and Antigravity projects from local activity. It never scans your home folder.

- Enter project numbers like `1,3` or type `all` to manage the listed projects you choose, including linked worktrees.
- Type `hooks` to apply only the listed client changes when offered.
- Press Enter to cancel. Unselected projects keep their current mode.

```sh
umbra doctor --setup
```

Review hook trust in your client and start a fresh thread. [Confirm delivery or disconnect](docs/guide.md#host-integration) · [Optional Codex setup plugin](docs/guide.md#codex-setup-plugin) · [Import earlier DuckDB history](docs/guide.md#history-and-recovery)

If you connected a client, disconnect before uninstalling with Homebrew. Review `umbra setup --remove`, then run `umbra setup --remove --apply`. If you changed client directories, restore the original environment variables and repeat removal for unresolved clients. Keep Umbra installed until removal confirms disconnection. Disconnecting leaves local history and test approvals in place.

| Client | What to expect |
| --- | --- |
| [Codex](integrations/codex/hooks.json) | Review the native hook commands in the client. Start a new thread in the project. |
| [Antigravity](integrations/antigravity/README.md) | Enable the plugin and start a new conversation. |
| [Claude Code](integrations/claude/hooks.json) | Experimental. Review the settings merge and inspect hooks in a new session. Tested with fixtures only. |
| [Hermes](integrations/hermes/README.md) | Experimental. Review local decisions in Desktop or connect agent tools with explicit repository aliases. |

[Replay a three-agent handoff](docs/demo.md) in a disposable repository.

#### Enable automatic hints in a trusted project

If you chose managed mode, you’re done. Managed mode enables claim checks and allows qualified hints. Switching from advisory clears existing test approvals. Source sharing and test execution require separate permission.

Already connected? Run `umbra setup` in another trusted project to get the same choice. In scripts, use `umbra setup --managed` to preview and `umbra setup --managed --apply` to opt in. Setup preserves existing managed approvals and leaves disabled projects off.

New installations already have automatic hints enabled. If status says **shadow** or **off**, check why before resuming. `umbra predict --auto` resumes collection and enables qualified hints across managed projects in this Umbra home.

### Verify your first session

1. Run `umbra doctor --setup`. Look for your client and **Already current**. If no client is configured, open it once and repeat setup.
2. Open a trusted Git checkout with a commit in your client. Start a fresh conversation and ask a normal question that requires reading a file.
3. Run `umbra status` in the same checkout. Look for **request followed by a tool in the same session**. If you see separate traffic, start a new thread in this checkout and ask the agent to read one tracked file. You can use it immediately, even while it learns. For a weekly review run `umbra predict --summary`.

If you see zero sessions, check the checkout and [client trust](docs/guide.md#host-integration). If sessions appear but the summary is empty, check for paused collection or an excluded project. The JSON **shadow** label describes the evaluation. Use `umbra status` for the current hint setting. The weekly review separates verified checks, reused results and denied reservations from forecast accuracy. Context offers alone cannot prove savings. [First-week guide](docs/alpha.md)

### Let Umbra learn

Use `umbra status` to see what happens next. [Enable hints in your project](#enable-automatic-hints-in-a-trusted-project) · [How coordination works](docs/guide.md#coordination)

| Hint state | What happens |
| --- | --- |
| Advisory | The project can record activity. Automatic hints require managed mode. |
| Learning | Umbra scores first steps across real requests. One long conversation can count. |
| Assisting | A reliable pattern can add a brief hint when the next similar request arrives. |
| Shadow | Forecasts stay local. Use `umbra predict --auto` only if you want qualified hints. |
| Off | Prediction is paused. Hook and checkpoint settings are separate. |

New Predict stores use automatic mode. Each pattern needs at least 30 scored comparisons across three active days in a rolling week, plus [quality checks](docs/predict.md#automatic-hints). There’s no countdown. When evidence weakens, hints stop.

> Example · In 32 of 36 similar requests here, the first observed step was code search.

### See what Umbra can measure

After an ordinary agent session, run these in the same Git project.

```sh
umbra predict --stats
umbra predict --readiness
```

For a seven-day overview, use `umbra predict --summary`. Its [check coverage](docs/predict.md#check-coverage) separates test commands the agent tried from results Umbra verified. [See what the summary excludes](docs/alpha.md#your-local-report).

Run `umbra predict --stats --json` to see [how the forecasts compare](docs/predict.md#adaptive-ranking). Under `adaptive`, compare `selected` with `repeat` and `common` on the same actions. Check `change_hits` to see whether Umbra anticipated a switch in activity. Under `different_file`, compare the shortlist with recently edited files. These scores appear as new outcomes arrive.

To see what Umbra can learn when it stays silent, compare [training and scoring](docs/predict.md#training-and-scoring). [Sequence replay](docs/predict.md#comparing-sequences) tests whether recent context helps predict the next and third operations. [Preference ranking](docs/predict.md#preference-ranking) uses explicit choices across sessions. Neither experiment changes permissions.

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
