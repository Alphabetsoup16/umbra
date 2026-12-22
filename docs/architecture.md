# Inside Umbra

[Operator guide](guide.md) · [Trust boundaries](../TRUST.md) · [Formal models](../formal/README.md) · [Release checks](release.md)

Umbra builds one executable. Each invocation handles a command or client event, closes its files and exits. A hook can observe an operation. Only the coordination and verification paths can authorize shared work.

```text
Agent event ──▶ hook envelope ──▶ turn ──▶ scoped observation
                                    │              │
                                    ▼              ▼
                                history       local learning
                                    │              │
                                    ▼              ▼
                               recovery      replay or hints

CLI request ──▶ dispatch ──▶ approval check ──▶ isolated tests
                                                       │
                                                       ▼
                                               verified receipt
```

## Follow one event

1. [Dispatch](../src/dispatch.rs) resolves the home and isolation policy. The [hook adapter](../src/dispatch/hook.rs) handles malformed envelopes before turn processing.
2. [Lifecycle](../src/lifecycle.rs) identifies the session. [Target parsing](../src/lifecycle/observation/targets.rs) recognizes literal tool inputs without evaluating them.
3. [Learning](../src/predict/learning.rs) updates scoped predictions. [Reports](../src/predict/reports.rs) evaluate behavior. The [hint policy](../src/predict/learning/assist.rs) can withhold a suggestion even when the forecast qualifies. No score grants a permission.
4. [Storage](../src/store.rs) owns migrations. [Prediction storage](../src/store/prediction.rs) owns the disk budget and activation state. Both use lower-level helpers and stay independent of scoring.

## Replacing a prediction model

The [engine](../src/predict/learning/engine/mod.rs) owns feature encoding, vote weighting and frozen trials. [Learners](../src/predict/learning/engine/models.rs) accept fixed categories and return tool probabilities plus a switch probability. They never see paths, prompts, credentials or client callbacks. [Resource ranking](../src/predict/learning/resources.rs) handles keyed file references separately.

Live training and forecast grading have separate deadlines. A stored input without a vote can update parameters but cannot be scored. Keep that distinction when adding a model.

[Sequence replay](../src/predict/learning/engine/sequence.rs) consumes the filtered report snapshot. It shares feature encoding, numerical helpers and baseline learners with the live engine. Its recurrent state and output layers live only for the duration of the report. Start new comparisons there before changing the live checkpoint format. [Preference ranking](../src/predict/preferences.rs) accepts direct choices independently of action prediction and check outcomes.

To replace a learner, implement `Learner`, wire its outputs into the expert list and update the [checkpoint codec](../src/predict/learning/engine/storage.rs). Bump the format version if feature positions, weights or output meanings change. Keep old readers for historical score arrays or give new scores a distinct key. An unknown checkpoint disables adaptive ranking in favor of the rolling control. Never reinterpret earlier bytes as new weights.

Exercise delayed outcomes, expired trials, recovery after a change of routine, checkpoint round trips, forgetting and project isolation. Compare with repeat and frequency on the same cases before changing the hint policy.

## Where changes belong

| Concern | Location | Keep stable |
| --- | --- | --- |
| Runtime | [Rust modules](../src/) | One binary. Keep subprocess limits and fingerprint encoding independent of product policy. |
| Shared inputs | [Resources](../resources/) | Review historical approval bytes before changing Python helpers. The standalone runner must match the reference literal. |
| Client contracts | [Integrations](../integrations/) and [plugin](../plugins/umbra/) | Host-specific discovery paths and permission boundaries |
| Behavioral checks | [Test harness](../test/) and [reference models](../test/reference/) | Independent scoring oracle. Keep the executable bound to scoped self-test approvals. |
| Packaging | [Build scripts](../scripts/) | Publish only from a reviewed commit and verify the unpacked snapshot. |

## Check a change

Use a trusted checkout and a temporary directory outside any Git worktree. With the locked crates already cached, run `python3 -IB scripts/native.py --offline`. This checks docs and layout, formatting, Clippy, Rust tests, release compilation, CLI behavior and the integration harness. Omit `--offline` for a temporary dependency cache. Installation requires `--install`.

`npm test` runs the same offline build and prints the integration candidate's SHA-256. For individual Node or Python tests, set `UMBRA_TEST_CLI` to an absolute candidate path. Python results nested inside Node tests are separate counts. Inspect skips. Live guests and [model checking](../formal/README.md) run separately.

Compare two reviewed builds on the same machine. Choose a temporary directory for the JSON output.

```sh
python3 -IB scripts/bench.py --stress --cli "$OLD" > "$LAB/before.json"
python3 -IB scripts/bench.py --stress --cli "$NEW" --baseline "$LAB/before.json"
```

The benchmark checks every synthetic write and flags binary or store growth above 10%. Timing and peak child memory are diagnostic. Repeat alternating runs before attributing a slowdown to a change. The p95 estimate uses only twelve timed hooks.

### Candidate budgets

The release build runs the synthetic stress benchmark before integration. The standard workload allows 4 MiB for the native executable, 192 KiB after ordinary reads and 10 MiB for the stress store. It checks p95 across twelve samples per path, allowing 30 ms for a read and 90 ms for a request with context. A latency breach gets one fresh run. Lost writes or excessive size fail immediately. These are development budgets on the supported Mac, separate from the runtime retention limit.
