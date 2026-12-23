# Umbra Predict — from shadow forecasts to a limited trial

[Predict reference](predict.md) · [Operator guide](guide.md)

The decision is whether a particular kind of help is worth offering in a particular project and host. Perfectly predicting a repetitive action can still save no work.

## Reliability evaluation

The [shared router](predict.md#when-to-stay-silent) belongs to report replay only. It unifies the decision rule across two horizons while retaining the original operation control. The request, preference and live permission systems answer different questions and do not take instructions from it.

**3.9 offline check.** Five repository-disjoint folds on 3,007 cached public SWE-smith trajectories excluded repositories shared with the Open-SWE sample. Use one trajectory per task, seed 211 for ordering and the repository hash modulo five for folds. Keep segments separate, assign constant intervals and group results by repository using the unknown-client model slot. Omit failed operations and mark the next accepted tool in an open segment. Recognized completions proxy for successful tool receipts. Fit on the training side of the replay cutoff, padding with ineligible rows to preserve the fold boundary. These traces cannot establish real client behavior. Synthetic fixtures exercise task attribution, file novelty and runner outcomes.

| Target | Windows | History | Learned | Context | Raw points | Calibrated points |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Next | 30,440 | 68.89% | 68.75% | 68.88% | 3,030 | 3,150 |
| Third | 17,332 | 62.05% | 57.51% | 62.05% | 324 | 322 |

The removed next-step head scored 57.26%. Reusing the compact GRU narrowed the gap to history. Next-step calibration improved simulated value by 114–120 points across orders 211, 431 and 787. Third-step value fell by 2–212 points. In the first order, 2,505 of 3,249 simulated preparations matched the next operation category. No suggestion qualified. The 85% precision target remains unmeasured.

A separate check on 1,626 deduplicated Open-SWE development tasks from 287 repositories lacked outcomes. Rehash repository keys with SHA-256 before taking five folds because the original partition already fixes the key modulo ten. Next-step calibration reduced simulated value from 2,570 to 2,323 across 29,704 windows. This is a development comparison, not an independent test of pretrained weights. No release or promotion decision should use these panels alone.

<details>
<summary>Earlier workflow experiments</summary>

**Offline check for 3.7** · Third-operation accuracy on public action sequences, first training order.

| Evaluation | Windows | Three-operation history | Masked direct | Paired | Momentum |
| --- | ---: | ---: | ---: | ---: | ---: |
| Open-SWE held-out repositories | 109,648 | 54.76% | 54.02% | 54.27% | 54.30% |
| Open-SWE held-out source groups | 18,745 | 62.17% | 62.42% | 63.88% | 63.96% |
| SWE-smith independent check | 18,619 | 60.98% | 60.71% | 60.86% | 60.91% |

The offline harness fit 208,375 windows with three training orders (211, 431, 787), resetting history every 32 operations. It used four action categories, constant timing and anonymous source groups as client proxies. Open-SWE panels informed development and can share repositories with each other. SWE-smith excluded overlapping repository keys. We added the history control after seeing the initial results. On 88 contributing SWE-smith repositories, the paired bootstrap interval for momentum minus the strongest control spanned −0.39 to +0.21 percentage points (95%, 1,500 repository resamples). The study cannot establish gains for real clients. Keep this comparison in shadow until independent client sessions show a reliable benefit without losing genuine changes.

**3.8 offline check** · Same public protocol as above. An initial version pooled operations and never switched. Separating operations was checked on a repository split within training. All previously examined panels below are exploratory. No client identity, timing or outcome was inferred from public traces.

| Panel | History | Workflow | Routed | Routed range across three orders |
| --- | ---: | ---: | ---: | ---: |
| Open-SWE held-out repositories | 54.76% | 54.30% | 54.84% | 54.81–54.84% |
| Open-SWE held-out source groups | 62.17% | 63.96% | 64.21% | 62.17–64.21% |
| SWE-smith | 60.98% | 60.91% | 61.07% | 61.07–61.12% |
| Open-SWE development partition | 55.38% | 54.87% | 55.53% | 55.41–55.53% |

The first three accuracy columns use order 211. On the first row, routing avoided 414 false alarms but correctly identified 319 fewer changes than history. On the source transfer row it fell 1.82 percentage points behind workflow in order 787. All four first-order repository bootstrap intervals for the difference from the better fixed expert included zero. The development partition added 23,265 windows. JetBrains had only eight usable windows after exclusions and served as a smoke check. Real client improvements remain unverified.

</details>

## What Predict measures

Predict records three separate questions under `by_host → decisions`.

| Channel | Forecast | Observable evidence |
| --- | --- | --- |
| request | What objective follows the completed turn? | Next recognizable request in the same session within 30 minutes. The sender may be a person or an agent. |
| interaction | How will the agent begin responding? | First recognized tool or runner event after a request, within five minutes. |
| agent | What operation follows the current one? | Next recognized tool or runner event within five minutes. |

The decision context uses role, objective, prior signal, action exclusions, check feedback and outstanding verification. The alternatives are a small vocabulary of observable categories. They describe plausible activity and cannot authorize tools. Out-of-set actions are counted separately. Requests are labels extracted from text, with no assertion about human authorship. No messages, interview transcripts, inferred personal attributes or simulated choices are added to the prediction store.

### Reading the reports

Use `umbra predict --stats --json` for observations and `umbra predict --replay --json` for the frozen comparison. Avoid previewing active forecasts during evaluation.

- Online forecasts are fixed before observing the answer. Counts decay over time and with new observations. The categorical forecast adds one uniformly distributed pseudo-observation. A separate estimate of top-choice reliability combines eight observations' worth of prior confidence with previous hits and misses in the same host, role and confidence band.
- Require five effective observations, a leading probability and adjusted confidence of at least 55%, and normalized entropy at most 0.75. These experimental rules only select which predictions to count as ranked. Report accuracy alongside coverage, abstentions and excluded alternatives. Compare raw and adjusted top-choice Brier scores on the same cases. Lower is better. The multiclass Brier score evaluates the entire unadjusted distribution.
- On replay, freeze a simple count model after the first 70% of eligible events per host. Score the remaining sessions only if unseen in that prefix. Compare the same ranked cases with frequency and previous-signal baselines. This is a diagnostic of context, separate from the continuously adapting model. Drift is late minus early accuracy within that held-out slice, available with at least 20 ranked cases per half. Changes can reflect a different task mix.
- For the last 256 eligible interaction starts, simulate up to three paths, three operations deep. Feed back predicted operations only. Stop branches that would require inventing a check result. Score exact paths against complete five-minute windows. Look at complete, issued and matched counts together. No actions run and no rollout trains the model.
- All these measurements are experimental. They do not count toward promotion. A missing event, missing host or small sample is a reason to withhold conclusions.

## Compare alternatives without changing live predictions

Run `umbra predict --replay --json`. Under each host's `decisions.holdout.experiments`, read the following together. These are diagnostics on resolved choices. There is no background work, new stored data, automatic promotion or external request.

- **Policies.** Each role reports cases, correct, wrong and silent counts (absent counters mean zero). Frequency, previous signal and exact context are frozen at the original split. Recent uses the last 12 strictly earlier resolved choices for the same context. Recorded is the actual online prediction, which can include older history. Guarded suppresses a recorded choice if a confident recent choice contradicts it. The short window is a challenger. It can do worse on rapid reversals.
- **Matched coverage.** `matched_correct` compares recent and recorded at the smaller number of ranked predictions, keeping each one's most confident choices and breaking ties in issue order. They can choose different cases. This retrospective comparison cannot select a production threshold. Also compare errors and silence across all opportunities.
- **Ambiguous requests.** For an uncertain forecast, consider the two leading request labels when the runner-up has at least 20% probability and outranks third place. Both need independent support for the same search or inspection under the same exclusions. Compare `shared_read.issued` with graded `cases` and `correct`. A missing, reset or changed-constraint follow-up is ungraded. This tests the type of operation only. It cannot identify the right file or establish intent.
- **Timing.** Compare recorded predictions at openings, immediately after a confirmed failure and elsewhere. Lead seconds sum observed delays for correct calls. They measure opportunity, not saved time or willingness to be interrupted.
- **Failure risk.** After a failed check, estimate the risk that the very next tool is another failed check on that profile. Flag only when a majority of at least five graded training examples in that host and profile repeated the failure. A different or inconclusive check is unknown. Track ungraded flags, false alarms and misses. A repeated failure alone does not establish a mistake.

The comparison excludes sessions seen in training and predictions issued at or before the cutoff. It orders pending cases by issue time, withholds same-second outcomes from recent memory and skips experiments on clock reversal. A session is new only within retained history. A missing resolution, hidden event or abstention cannot establish success. These checks do not measure actual time saved or model version transfer.

### Evaluating a candidate

Use [offline research](predict.md#offline-policy-research) for a bounded comparison. Check the final wrong and silent counts alongside correct calls, Brier score and lead time. A development winner can lose to either control on fresh sessions. Treat that as evidence against adopting it. Changing thresholds after seeing those results requires another independent window. The research score cannot authorize a trial or establish time saved.

### Shadow recovery evaluation

The recorder captures alternatives actually available when a check fails. The [replay comparison](predict.md#after-a-failed-check) evaluates fixed rules and removes redundant choices for that comparison. Review the proportion of missing targets and ungraded reads before interpreting any advantage. A changed host can change visibility of reads even if user behavior is unchanged.

These offline policies cannot change prompts. The [first-step hint trial](predict.md#automatic-hints) has separate gates. No trial assignments, unsolicited reads, retries, handoffs, generated policies or new permissions are involved. The first proposed experiment requires separate approval after two independent passing windows. It would compare time to useful evidence with silent controls. File matches cannot answer that question.

### Next experiments

Run identical synthetic scenarios against competing predictors. Change one factor at a time, including a missing tool, an ambiguous request, a failed check, an interruption, a reversal and a correction. Use the isolated tests in `test/test_predict.py`. Run synthetic CLI trials with a disposable `UMBRA_HOME`. Never seed the personal store with invented observations. Compare the ordering of strategies on synthetic and real holdouts. If they disagree, investigate before selecting a winner.

For a real check, compare a recent-action baseline, the current categorical model and a version with one context field removed. Keep a feature only if it improves held-out error or coverage at matched quality without materially increasing latency or storage. Assess new projects independently and split by agent version when reliable version metadata exists. Neither transfer between projects nor performance after a model upgrade has been demonstrated yet.

## Criteria for a limited trial

Require the existing readiness gates for the relevant capability and host. Look for stable gains on multiple non-overlapping real windows, sufficient lead time and acceptable false alarms. Check the worst-performing contexts and whether adjusted confidence actually improves prediction. If evidence is sparse, keep collecting and inspect missing hooks. Avoid lowering thresholds just to trigger a trial.

With separate user approval, trial one reversible intervention such as a validated source range on one host. Compare a randomized subset of eligible turns with silent controls. Measure time to first useful evidence, wasted work and corrections. Keep external reviews, edits, approvals and tests outside the intervention.

## Release criteria

Require measurable net benefit on real work, regression monitoring, a working disable switch and a tested rollback to silent observation. Retire components whose incremental value disappears. Keep the 128 MiB cap and on-demand operation. Release decisions stay with the user.

## Evidence behind this approach

[Stanford HAI](https://hai.stanford.edu/policy/simulating-human-behavior-with-ai-agents) compared interview-conditioned simulations with individual survey responses and repeatability. The analogous question here is whether additional workflow context improves prediction over much simpler alternatives. Its survey figures are not targets for coding tasks.

[Centaur](https://pmc.ncbi.nlm.nih.gov/articles/PMC12390832/) and a [critical follow-up](https://arxiv.org/abs/2508.07887) motivate testing one-step choices separately from recursive behavior after reversals. [LongNAP](https://generalusermodels.github.io/nap/) motivates selective forecasts. [SimulatorArena](https://aclanthology.org/2025.emnlp-main.1786/) suggests evaluating whether simulators rank alternatives similarly to people. [Mind the Sim2Real Gap](https://arxiv.org/abs/2603.11245) explains why cooperation and feedback in simulated conversations need validation against real users.

## Which algorithm earns its place?

The [replay challengers](predict.md#replay-challengers) test two hypotheses. [Bayesian context trees](https://arxiv.org/abs/2007.14900) motivate borrowing strength from less specific contexts. Our fixed hierarchy is a simpler approximation. [Fixed share](https://www.sciencedirect.com/science/article/pii/B9781558603776500438) motivates shifting weight between long-term and recent behavior when workflows change.

Keep a challenger only if it improves held-out error or correct calls at equal budget across independent sessions. Inspect stable workflows, reversals and failures separately. Track replay time and storage alongside the results. Synthetic wins alone cannot justify a live change.

The one-slot preparation simulation tests whether even a single anticipatory read could be useful. Consider a [constraint solver](https://microsoft.github.io/z3guide/docs/optimization/softconstraints/) only if multiple compatible preparations must compete for time and memory and simple enumeration becomes costly. Authorization always comes from the existing checks. A forecast or plan grants no permissions.
