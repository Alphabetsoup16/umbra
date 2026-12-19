# What can still happen after ownership changes?

[Operator guide](../docs/guide.md) · [Writer model](Writer.tla) · [Shared check model](Checks.tla)

![A writer can release or expire. A running check can pass or be abandoned.](../docs/lifecycle.svg)

Each row is one reachable change of phase. Read across a row. For example, a clean expired reservation can be recovered. Joining a running job leaves its phase unchanged, so it has no arrow here.

## Scope of the guarantees

| Model | Bounded system | Safety | Progress assumption |
| --- | --- | --- | --- |
| Writer | One checkout, two clients, two generations | Only the current owner and generation can pass a guard. Releasing or recovering a dirty reservation is forbidden. | If recovery stays enabled for a clean expired lease, someone eventually invokes it. |
| Checks | One ordinary matching check key, two job generations, up to two followers per job | At most one job is authoritative. Publication requires a matching worker, current inputs and approval. | A continuously enabled finish eventually occurs, including abandonment. |

Weak fairness is an assumption about scheduling. Recovery is still explicit. A single writer slot and atomic transitions model the intended transaction boundaries. The models cannot establish that every OS process stopped, that Git and SQLite update atomically together, or that another process cannot change files after a successful guard. Failed and invalid checks collapse into the no-success outcome. Fresh runs, different keys, external resources, reapproval and arbitrary interleavings outside these bounds need separate integration tests.

## Run on demand

The [driver](verify.py) uses a temporary directory. It makes no network requests. From a full trusted checkout, point it at a separately verified [Everystate 0.4.12 macOS arm64 binary](https://github.com/mattzcarey/everystate/releases/tag/v0.4.12). Its release archive SHA-256 is `9cc917ad19df23575dd419dd0464e829daccf402b7f0738b4268e8b853ea3044`. The driver checks the extracted executable separately. To cross-check with [TLC 1.8.0](https://github.com/tlaplus/tlaplus/releases/tag/v1.8.0), supply the pinned JAR and a trusted Java runtime. The verified JAR was built from upstream revision `7c00e6c`. The driver checks its SHA-256 before execution.

```sh
python3 -IB formal/verify.py --engine /path/to/everystate
python3 -IB formal/verify.py --engine /path/to/everystate --tlc /path/to/tla2tools.jar --java /path/to/java
```

Use `--write` to regenerate the diagram after changing the model. Review the diff before committing. Use `--export` with an empty local directory to retain generated counterexamples. Each JSON array can be replayed with the matching model from this directory, for example `everystate conform -trace /path/to/Writer-stale.json Writer.tla`. Expect a mismatch at the final step.

1. Both models must pass safety, progress and deadlock checks. Terminal states explicitly permit an idle step. If supplied, TLC must also pass and reach the same number of distinct states.
2. The driver enables one fault at a time in temporary configurations. Stale writer, foreign writer, dirty release, duplicate job, stale worker, changed inputs and revoked approval must each violate the invariant. The corrected model must accept the prefix and reject the final transition. These generated regressions exercise the specification.
3. Four [CLI tests](../test/coord.test.mjs) emit partial traces from real commands in synthetic repositories. They cover a replacement lease, a guarded edit, three callers sharing one check, and revocation during execution. The shared trace reconstructs joins from the observed job IDs and caller results. The order of indistinguishable followers is immaterial. The checker must match every observation with no hidden steps. A conforming finite trace shows a possible execution and cannot establish progress.
4. The diagram is generated from phase changes reported by the checker. The ordinary documentation check detects changed model inputs. It does not run a solver.

The CLI fixtures have disposable homes and disable Predict for this run. Neither solver is a runtime dependency. No trace from a personal checkout is required.
