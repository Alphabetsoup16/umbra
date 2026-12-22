# What should an agent anticipate?

[Try Umbra](README.md#try-it) · [Give feedback](https://github.com/Alphabetsoup16/umbra/issues/new?template=feedback.yml) · [How we evaluate forecasts](docs/predict-roadmap.md)

A check fails. You usually read the caller before editing. Should the agent find that caller for you? A correct guess is only the first piece of evidence.

## Now · Learn before suggesting

Umbra observes selected events from connected clients, records a forecast and scores it against what happens next. In managed projects, Predict can share a qualified [hint](docs/predict.md#automatic-hints) about the first step. A hint cannot change a file, start a test or grant permission.

The immediate priorities are reliable setup, correct attribution across turns and honest handling of missing data. We want to know where a first session breaks and which features bring you back.

## From 1.0 to 2.0

The goal is to save a useful step while preserving the user's decision. Experiments can overlap. Each milestone needs evidence before rollout. Dates and version numbers alone never enable advice.

| Milestone | Question | Exit test |
| --- | --- | --- |
| 1.1 · Discover | Can one known symbol predict the next useful locations? | [Offline shadow trials](docs/predict.md#symbol-discovery) preserve the answer and count the cost of every miss. Keep the normal CLI unchanged. |
| 1.2 · Verify | Is the proposed evidence sufficient on this revision? | Match each reference to a tracked file, a revision and a source range. Recheck changed inputs. Compare with reuse of already visible evidence and a batched lookup. |
| 1.3 · Personalize | Does local history help beyond code structure alone? | Compare both approaches on later sessions, separately by client and project. Keep requests, agent actions, successful checks and explicit corrections distinct. |
| 1.4 · Measure | Does a real agent finish the same work with fewer calls and tokens? | Pair fresh tasks across clients and languages. Include preparation, retries, verification, total model usage, disk reads and tail latency. Report skipped tasks. |
| 1.5 · Pilot | Is the intervention useful enough to interrupt someone? | Run a reversible opt-in comparison against silence. Make the reason and the evidence easy to inspect. Test rollback, opt-out and deletion before widening access. |
| 2.0 · Stabilize | Can the engine change without disrupting users? | Freeze the evidence and adapter contracts, migrate existing installations safely, and remove challengers that add cost without a measured benefit. |

### 2.0 release

[Source context](docs/predict.md#source-context) is an opt-in project feature.
The [paired benchmark](docs/predict.md#context-benchmark) supports testing
small named files. Wider delivery remains off. The next checks are independent
repository tasks, hidden dependencies and reducing duplicate reads on Hermes.
Symbol discovery and recovery ranking remain observational.

## 3.0 · Measure useful context

The [helper selector](docs/predict.md#helper-selection) now runs in shadow on eligible requests. Existing installs retain their permissions. Independent cross-turn evaluation and client qualification remain open before expanding delivery.

### What comes next

1. **Make the baseline trustworthy.** Keep offered turns out of blind scores.
   Report offers and the first observed follow-up separately. Count incomplete
   prediction windows consistently. Compare latency against the released binary.
2. **Find smaller evidence.** Measure how often a named function fits when the
   whole file does not. This experiment stays silent. Include ambiguous names,
   edited files, missing imports and oversized dependencies as negative cases.
3. **Test work across turns.** Compare ordinary tools, batched reads and focused
   evidence on independent repositories. Repeat with a changed revision. Verify
   final answers or executable repairs before crediting saved operations.
   Include context preparation, retries, cache reads and uncached tokens.
4. **Qualify each client separately.** Keep the existing scope unless the
   pilot meets the quality and cost targets below. A faster hook alone does
   not justify sending more code. Preserve the current opt-out and rollback.

[SWE-Pruner](https://arxiv.org/abs/2601.16746) motivates task-specific selection.
[SWE-ContextBench](https://arxiv.org/abs/2602.08316) motivates related tasks
that test whether earlier context helps after a change. Neither paper measures Umbra.

### What earns a pilot

Target at least 30% fewer tool calls and 20% fewer total model tokens against a strong current control. Require no lost correct solutions on the paired evaluation. For selective suggestions, report both coverage and precision. Aim for at least 40% coverage and a 95% lower confidence bound of 85% precision, checked across independent projects. Include wrong suggestions, extra work and tasks where Umbra stayed silent. An offline lookup benchmark cannot qualify a live recommendation.

Permission checks remain independent of predictions. No forecast can grant trust, approve an edit, send data or infer a durable user preference from agent behavior.

## Help shape the next decision

Try one ordinary task. Tell us about one moment you wanted help and one where you wanted the agent to wait. [First-week feedback](docs/alpha.md) is optional. Use synthetic examples and keep private work on your machine.
