# Help improve Umbra

**Start with an issue.** We welcome bug reports, questions and workflow ideas. The most useful report shows a moment when the agent could have made a better decision.

Pull requests are limited to the owner and invited repository collaborators. Anyone with access to this repository can use the **Issues → New issue** menu. A previous contribution alone does not grant write access.

**If a report could expose data or weaken an approval boundary, stop and use the [private reporting instructions](SECURITY.md#report-privately).** Even a private issue can reach other readers and notification systems.

## Choose a form

| Form | What helps us act |
| --- | --- |
| Share your first week | A single moment of friction or a reason to use Umbra again. No logs needed. |
| Report a bug | A version, a minimal reproduction and the difference between expected and observed behavior |
| Ask a question | The task, where you got stuck and which part of the guide you tried |
| Suggest an improvement | A repeated frustration, a sign of success and a case where the agent should leave you alone |

Search existing issues first. Add a new observation to a matching thread or open one issue per problem. You can suggest a solution in plain language. No patch or benchmark is required.

### Example of a useful report

> **Setup preview changes files in a new home**
> In a disposable account with no agent clients, I ran `umbra setup` without `--apply`. I expected a list of changes. Instead I found a new launcher. The behavior repeats after removing it.

This is a fictional example. Include the version from `umbra --version` and your platform. Replace project names, commands and data with invented examples. Leave out real prompts, screenshots, logs, database exports, configuration files and tokens. [See what Umbra stores](docs/privacy.md#what-remains).

## For invited collaborators

1. Agree on the smallest observable change. For prediction experiments, state the baseline, the outcome you can measure and what would count as a loss.
2. Use a disposable Git checkout and isolated home. Keep fixtures away from personal history and [real prediction streams](docs/predict.md#collection-coverage). Never run an unfamiliar issue reproduction in a trusted project.
3. Add a regression that fails before the fix. Run `python3 -IB docs/check.py` for documentation, `npm test` for integration checks against the installed CLI and `python3 -IB scripts/native.py --offline` for the full [local checks](docs/architecture.md) with cached crates. Use the [release checks](docs/release.md) for packaging.
4. Open a focused PR. Include the result, limitations and any effect on permissions, storage, upgrades or rollback. Ask another maintainer to review sensitive changes. Automated checks are local.

[Development guide](docs/guide.md#development) · [Design principles](DESIGN.md) · [License](LICENSE)
