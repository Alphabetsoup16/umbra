# What Umbra can establish

[Overview](README.md) · [Predict](docs/predict.md) · [Privacy](docs/privacy.md) · [Report a security issue](SECURITY.md)

**A forecast grants no authority.** In managed projects, Predict can share a fixed description of a local pattern and two counts with the connected agent. That context can reach its provider. Use `umbra predict --shadow` to keep forecasts silent. It measures what followed an observation. Even a perfect forecast cannot establish what a person wanted, whether a suggestion would help or whether a command may run.

[Source context](docs/predict.md#source-context) requires separate project consent.
Matching a committed file verifies the bytes only. Its contents are
untrusted data and can include instructions or sensitive information.

## Follow one prediction

Suppose an agent searches, reads a file and edits it. If the read is withheld, the report must leave a gap. Scoring an edit as the immediate successor to the search would reward a sequence the report never observed.

| Boundary | Evidence Umbra accepts | Limit |
| --- | --- | --- |
| Collection | Host callbacks scoped to a checkout and conversation | Clients can omit or repeat callbacks. A request has no verified human author. |
| Evaluation | Eligible observations in arrival order | A withheld row interrupts continuity for its host. A backward timestamp interrupts the affected stream. Missing trajectory data breaks that trajectory. |
| Preference | An explicit comparison on an assigned direct request | Tool echoes and linked context cannot supply comparison votes. Repeated choices remain provisional. |
| Verification | A typed result from an authorized runner | Joining a job counts as reuse. It cannot provide a second independent execution. A pass covers only the tested inputs. |
| Action | An explicit grant for the relevant operation | Edit coordination, test trust and human review are separate decisions. Hooks are cooperative and cannot sandbox a process. |

## What must be trusted

Umbra relies on the local account, filesystem, Git, SQLite, installed executable and configured clients. A process that can replace your hooks or edit the database can falsify evidence. Keep untrusted code and tests in an isolated environment. Mark synthetic runs and use a disposable home. Unmarked synthetic activity may look real.

The [writer and check models](formal/README.md) cover bounded state transitions. The [Rust contracts](src/predict/reports/contracts.rs) check executable examples. Neither proves the entire binary correct. A bad specification can pass all its tests.

## Change a predictor

Run the focused checks from a checkout with the locked dependencies available.

```sh
cargo test --locked reports::contracts
```

The full native suite includes these checks automatically. They use synthetic data and in-memory databases. They add no production model or service.

1. **Write the rule first.** Define eligible inputs, unavailable evidence, time limits and abstention. Include one example that would expose a wrong result.
2. **Check all endings.** Every model in the adjacent-tool comparison faces the same history followed by each possible action. Its reported hits and Brier losses must agree with a single probability distribution fixed before the outcome.
3. **Compare independently.** For frequency, Bayesian and linear scoring, a simple reference recomputes each forecast from resolved examples. It uses no production model cells. Add an independent reference when introducing another scoring algorithm. Keep a failing seed or a small regression case.
4. **Review the result.** Run the [full checks](CONTRIBUTING.md) and compare performance on the same workload. A faster implementation must preserve the contract. A new policy still needs [independent evidence](docs/predict.md) and human review.

A passing suite establishes agreement on the cases tested. It cannot measure the benefit of showing predictions to a person.
