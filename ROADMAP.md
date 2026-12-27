# What should an agent anticipate?

[Try Umbra](README.md#try-it) · [Give feedback](https://github.com/Alphabetsoup16/umbra/issues/new?template=feedback.yml) · [How we evaluate forecasts](docs/predict-roadmap.md)

A check fails. You usually read the caller before editing. Should the agent find that caller for you? A correct guess is only the first piece of evidence.

## Now · Learn before suggesting

Umbra observes selected events from connected clients, records a forecast and scores it against what happens next. In managed projects, Predict can share a qualified [hint](docs/predict.md#automatic-hints) about the first step. A hint cannot change a file, start a test or grant permission.

The immediate priorities are reliable setup, correct attribution across turns and honest handling of missing data. We want to know where a first session breaks and which features bring you back.

## Decide when to trust a forecast

[Replay](docs/predict.md#when-to-stay-silent) compares history and learned predictions on the same later sessions. [Results vary by dataset and horizon](docs/predict-roadmap.md#reliability-evaluation). The new comparisons stay offline and do not affect live hints.

### Verify the connection

Check that a request reaches a tool in the same session. Separate failed attempts from verified reads and missed switches from wrong destinations. Keep activation tied to independent evidence.

[Source context](docs/predict.md#source-context) remains opt-in. The [paired benchmark](docs/predict.md#context-benchmark) covers small named files. The [helper selector](docs/predict.md#helper-selection) remains in shadow.

### What comes next

The [graded context pilot](docs/predict.md#paired-repair-pilot) found promising
Codex savings. Antigravity repeated every successful read. The new selector
stays in shadow while we answer three questions.

1. **Are we improving on the existing selector?** Compare ordinary tools,
   the best current packet and graded packets on independent repositories.
   Include incorrect, ambiguous and oversized candidates.
2. **Does the work disappear?** Count successful reads separately from errors,
   retries, total tokens and uncached tokens. Test changed revisions, partial
   reads and compaction. Validate repairs and affected tests by execution.
3. **Which clients benefit?** Require a quality and cost win per client.
   Keep the opt-out, source permissions and test approvals independent.

[SWE-Pruner](https://arxiv.org/abs/2601.16746) motivates task-specific selection.
[SWE-ContextBench](https://arxiv.org/abs/2602.08316) motivates related tasks
that test whether earlier context helps after a change. Neither paper measures Umbra.

### What earns a pilot

Target at least 30% fewer tool calls and 20% fewer total model tokens against a strong current control. Require no lost correct solutions on the paired evaluation. For selective suggestions, report both coverage and precision. Aim for at least 40% coverage and a 95% lower confidence bound of 85% precision, checked across independent projects. Include wrong suggestions, extra work and tasks where Umbra stayed silent. An offline lookup benchmark cannot qualify a live recommendation.

Permission checks remain independent of predictions. No forecast can grant trust, approve an edit, send data or infer a durable user preference from agent behavior.

## Help shape the next decision

Try one ordinary task. Tell us about one moment you wanted help and one where you wanted the agent to wait. [First-week feedback](docs/alpha.md) is optional. Use synthetic examples and keep private work on your machine.
