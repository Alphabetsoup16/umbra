# Predict and automatic hints

[Overview](../README.md) · [Operator guide](guide.md) · [Evaluation protocol](predict-roadmap.md)

Umbra Predict uses local events from connected clients to forecast the next action or file. It runs on demand without a background service, screen capture, keystroke logging or a network request. A forecast cannot run a command, grant permission or change a test result.

| Question | Where to look |
| --- | --- |
| What did Umbra anticipate? | [Read a forecast](#reading-the-short-term-forecasts) |
| When will my agent see a suggestion? | [Automatic hints and shadow mode](#automatic-hints) |
| Is it learning from this client? | [Collection coverage](#collection-coverage) |
| Is the forecast better than a simple guess? | [Read a report](#read-a-report) and [compare alternatives](#replay-challengers) |
| When should the agent stay quiet? | [Reliability replay](#when-to-stay-silent) |
| What stays on my machine? | [Storage](#storage) and [privacy](privacy.md) |

| Command | Scope |
|---|---|
| `umbra predict` | Recent forecasts and ranked three-step branches for this checkout, branch and revision |
| `umbra predict --why` | Recent event labels, ranking signals, suppressed actions and validated file references |
| `umbra predict --summary` | [Seven-day local feedback summary](alpha.md#your-local-report) with aggregate forecasts and check coverage |
| `umbra predict --stats` | Seven-day counters, agent trajectories, check outcomes and global disk usage |
| `umbra predict --readiness` | Per-agent accuracy, coverage, baselines, lead time and unmet review criteria |
| `umbra predict --replay` | Compare recorded forecasts with the current policy starting cold in memory |
| `umbra predict --research` | Compare fixed candidate policies on separate sessions and save aggregate results |
| `umbra predict --preferences` | Separate instructions, corrections, repeated signals, observed sequences and current project controls |
| `umbra predict --auto` | Resume collection and allow qualified hints in managed projects across this local Umbra home |
| `umbra predict --off` / `--shadow` | Pause across this local Umbra home and clear active forecasts, or resume silent observation |
| `umbra predict --forget` | Delete this project's prediction records only. Reusable SQLite pages may remain allocated. |

All views support `--json`. Existing project coordination opt-outs also suppress new observations. Use the dedicated Predict switch to pause without changing test approvals.

## Reading the short-term forecasts

Run `umbra predict --stats --json` inside a project. Optional sections appear as new outcomes arrive. Older rows have no scores for these comparisons.

| Section | What one observation means |
| --- | --- |
| `selection` | The rolling control. The next tool arrived within 30 seconds. Compare `selected`, `model`, `repeat` and `common` hits against the same `evaluated` count. Missing hit counters mean zero. |
| `stage_changes` | Work moved between exploration (inspect or search), implementation (edit) and verification (a check) within five minutes. Compare `hits` against `prior_hits` for the fixed explore → implement → verify → explore cycle. |

The selector begins with the original model. Once a comparable outcome arrives, it uses the strongest rule over at most 16 recent observations, preferring simpler rules on ties. It keeps abstentions and leaves forecasts with explicit exclusions alone. Each score uses the choice made before observing the answer. Stage predictions learn the more frequent destination from each stage. Repeated edits do not count as stage changes. A shell attempt breaks the stage chain.

These are local forecasts. They grant no permissions and do not change the separate gates for showing a hint. An echoed prompt on an Antigravity edit is tool context only. Within an active stream Umbra remembers up to eight keyed edit identities to distinguish repeated delivery from separate edits to the same path. Without an ID the one-second fingerprint check still applies.

### Adaptive ranking

The local forecast can use a weighted vote when the original forecast names a tool. On a new project the workflow prior goes first. Each observed successor within 30 seconds grades the votes recorded before it arrived. Recent misses reduce an expert’s influence. The rolling selector remains a control and a fallback. Constraints, missing evidence, previews and new tasks limit which observations can train the model. A tool that first identifies a checkout can start a forecast for the *following* tool only.

In `adaptive` compare `selected` with `raw`, `repeat`, `common`, `memory`, `linear` and `neural` on the same `evaluated` cases. The memory vote uses up to 32 recent examples in this project. The linear and neural models learn the next tool and whether activity will change. Each client is a feature within a shared project model. A check outcome describes the current state and never substitutes for a human preference.

Look at `changes` and `change_hits` separately. Predicting a switch from inspection to search when an edit actually followed detects a switch but misses the next tool. The `switches` counters show detections and false alarms. These scores never enable agent hints or authorize work.

For consecutive tracked single-file edits within five minutes, `different_file` compares the prepared shortlist with the three most recent other files. Repeated edits to the current file do not earn hits. Explicit references and matching tests take precedence over learned companions and recent edits. A preview checks the index and file contents before returning paths. The forecast is local and performs no speculative tool calls.

### Training and scoring

Live multi-step scores now require the full observation window, just like replay.
An early hit retains its first lead time. If a turn ends before the window
closes, neither an early hit nor a miss counts. Previously stored scores stay
unchanged. Use replay for a consistent comparison across versions.

`umbra predict --stats --json` reports `training` per host. The live learners can use more observations than the scoreboard.

| Counter | What arrived | Effect |
| --- | --- | --- |
| `scored` | A successor within 30 seconds of a recorded vote | Grade the frozen predictions, update expert weights and learn once |
| `late` | A successor after 30 seconds and within five minutes | Train the linear and neural models and update example memory only |
| `abstained` | A successor within five minutes of an eligible tool with no next-tool vote | Same training, no score |
| `expired` | A pending input outside the learning window | Discard the pair |

For example, an edit 45 seconds after inspection can teach a transition. It cannot turn an expired prediction into a hit. A request, restriction, exposure, task reset or closed turn interrupts training. These counters cover recorded pairs, so a session ending after a single action contributes no pair. Older scored votes remain visible. Earlier abstentions are never backfilled into live state.

### Comparing sequences

`sequence_replay.by_host` in `--stats` and `--replay` runs a separate experiment in memory. It starts fresh, reads eligible project observations in receipt order and fixes each prediction before the answer arrives. Hosts share the project’s workflow model. The compact model also has per-client project and task adjustments. Each stream has its own short-term state. The experiment tracks up to 128 active streams and reports evictions.

#### Workflow transfer

Can a pattern learned in one client help predict what happens three operations later in another? Look at `sequence_replay.alignment` for training support and `sequence_replay.by_host.<host>.alignment` for scores. These reports run locally in memory. They never save weights or change hints.

Replay fits on complete windows in the first 70% of receipts. It freezes every model and scores only later windows from sessions absent from training, with both endpoints after the cutoff time. Both sides need a known session, three further operations in the same stream within five minutes and no interruption. Reversed timestamps or fewer than two learned patterns suppress evaluation. A later session may still use a familiar client.

* **Controls** compare repeating the current operation, frequencies by current operation and a smoothed history of up to three operations. Two direct predictors use the original history or mask the client throughout the history.
* **Workflow models** encode the three future operations with the existing fixed GRU and cluster those examples into up to eight patterns. At forecast time the prefix alone predicts a distribution over patterns. Training counts translate that distribution into a third-operation forecast.
* **Alignment** trains on two views of the same prefix, one with the client masked. It never pairs unrelated sessions. The momentum variant mixes 80% of the observed pattern target with 20% from a moving average of earlier student weights. All learned heads use averaged weights for scoring.

Compare `hits` on the same `evaluated` windows. Check `change_hits` against `changes` and `false_alarms` against unchanged cases. A return to the starting operation counts as unchanged here. Lower `switch_brier` means better probability forecasts. `prototype_hits` measures pattern agreement for the momentum variant and says nothing about task success.

#### Choosing between history and workflow

The `routed` forecast in the same alignment report defaults to `suffix` (recent history). On a disagreement, it can choose `momentum` (learned workflow). Each decision uses the current operation, which predictor expects a repeat, and which one prefers its own answer by a larger probability margin. The same 30 cases serve all clients in the project.

During training, replay records the two choices **before** intervening operations can change them. Three steps later, only the first decisive result per case in each client session votes. If neither expert was right, the session can still vote later. A case needs at least 16 votes and a workflow lead greater than twice the square root of its vote count. This is a conservative rule of thumb. Sessions can share tasks and are not necessarily independent. The vote counts freeze with the other models.

Read `sequence_replay.alignment.routing` for session votes and qualifying cases. Each client's `alignment.routing` reports disagreements, available wins (workflow alone was correct), overrides and their wins and losses relative to history. An override can leave both predictors wrong. Routed hits equal history hits plus wins minus losses. Compare change hits and false alarms separately before judging usefulness.

#### Comparing routing choices

The `routing` section of `umbra predict --stats --json` compares the selected
forecast with two alternatives. `vote` counts each expert’s top choice with
its reliability weight. `run` also checks similar recent repetitions.
Only choices recorded before the outcome can score. Older records may
support fewer comparisons. Neither alternative changes live hints.

#### When to stay silent

Look under `sequence_replay.by_host.<host>.alignment.reliability` in `umbra predict --replay --json`. This comparison runs automatically in memory during reports. It never fetches files, sends a prompt, alters live hint settings or trains the installed model.

| Report | Target | Learned forecast |
| --- | --- | --- |
| `next` | Next operation within 30 seconds | Existing compact GRU with project and task adjustments |
| `third` | Third operation within five minutes | Workflow model described above |

The `specialist` comparison tests whether a specific change of direction
has enough support to replace a fallback prediction. It cannot displace
a supported contextual decision. Compare its exact change hits and false
alarms against `context` on the same events. It runs only in replay.

Both horizons use the same session-disjoint split and separate reliability counts. The compact model covers four actions. It preserves the history estimate for a check and divides the remaining probability among the four. A check interrupts the compact model. The next history-only forecast counts in comparisons as `history_only`, earns no votes and cannot trigger a simulated intervention.

1. **Freeze the choices.** The two forecasts use only evidence available at issue time. Incomplete or interrupted windows earn no credit.
2. **Resolve disagreements.** Start with the observed signal, then try the task and finally the operation rule. The signal can identify failure, retry, recovery, a tool result or novelty within the last eight confirmed file targets. Unsupported cases fall back to history. The signal and task rules share evidence by disagreement type across the project. A supported rule may favor either expert.
3. **Check confidence.** Each expert has five confidence bands, separated by agreement and by repeat versus change. Count the first observation per band per session, including cases where both experts miss. Signal, task and confidence counts retain the most recent 64 contributing sessions per case. The operation control retains all training votes. Require 16 observations before trusting a band. Use the lower of the forecast probability and the observed hit rate smoothed with four hits and four misses.
4. **Simulate a decision.** Only a switch to search or inspection qualifies. Above two-thirds confidence, simulate preparation. At 85% or higher, simulate a suggestion instead. Everything else stays silent.

Read `history`, `learned`, `operation` and `context` on identical windows. Wins and losses compare context to operation. A source count records which rule decided, even if it agreed with the control. Compare `raw` and `calibrated` across all actions above two-thirds confidence. A correct forecast earns one point and a miss costs two. These are simulated points. The narrower `shadow` breakdown counts silent, prepare and suggest decisions. A correct operation category does not identify a particular file. Actual delivery stays zero and savings remain unknown. See [evaluation limits](predict-roadmap.md#reliability-evaluation).

#### Direction changes

`sequence_replay.by_host.<host>.direction` scores consecutive eligible operations within 30 seconds. The model uses up to four earlier operation types, the current run length and the gap before the current operation. It combines timing and sequence probabilities equally. Each project and client learns independently in memory. No recommendation or stored model changes.

- `online` grades predictions before each update. `later_online` covers outcomes in the final 30% of the event stream, including continuing sessions. Learning continues throughout. This is separate from the frozen, fresh-session comparison below.
- `change_hits` requires both the switch and the correct next operation. Compare `hits`, `false_alarms` and the linear control on the same pairs. `switch_only` predicts a switch if total probability across alternatives exceeds half, even if repeating is the most probable single action.
- `destination_hits_given_switch` assumes a switch occurred and scores the best alternative. Compare it with the most likely alternative after the current action alone. Neither number measures whether the model knew when to switch.
- **Decision timing** compares `timing` with `switch_only` on exactly the same pairs. Compare detected switches, false alarms and correct destinations together. Lower `switch_brier` means better probability forecasts. The timing adjustment learns past probability errors and leaves the destination alone.
- `timing.coverage` counts scored decisions with evidence. Verified runner results distinguish a failure, another failure or recovery on the same profile within five minutes. An attempt alone says nothing about success. For single-file reads and tracked edits, new means absent from the last eight distinct confirmed files in this stream. This proxy cannot measure understanding. The first file seeds the window. Missing evidence leaves the original probability unchanged.

A simple local `fd` or `fdfind` lookup counts as a search. It gives no credit for opening a file, even if the search returns one match. Umbra skips compound commands, execution flags and alternate search roots when classifying these lookups.

Managed projects also accept structured outcomes from supported Codex and Antigravity observations. A tool error can mark an existing unexposed stream. It never earns credit for a read, creates a test result or confirms a file. The next accepted tool operation within 30 seconds can carry `after_tool_error`. Replay then forecasts **the operation after that one**. It does not use the marker to predict an operation already observed. Explicit completion (`tool_ok`) is a fallback when file evidence is missing. An operation completing says nothing about task quality.

Only categories enter replay. No error messages, outputs or exit codes are stored by this feature. A pending marker uses a timestamp in the existing stream, expires logically after 30 seconds and is dropped on stream replacement. Cancellations and blocked operations supply no evidence. Unsupported envelopes, missing targets and failures before the stream opens may be absent.

#### Other sequence comparisons

- **Next** predicts the very next operation within 30 seconds. **Third** predicts exactly the third operation ahead within five minutes. Compare `hits` on the same `evaluated` examples and `change_hits` on the same `changes`. A third-step hit does not mean the entire sequence was correct.
- **Repeat**, **linear** and **neural** provide controls. **GRU** uses a small gated recurrent unit with fixed recurrent weights and trained output layers. It sees recent activity, elapsed-time categories and the last verified result. Differences reflect both features and model design.
- **Check after action** scores the pending pass or fail prediction only when the next operation is a verified check within five minutes. `prior_correct` uses the last known result, defaulting to pass. Compare detected failures and false alarms. A missing, skipped or inconclusive result supplies no outcome label. This does not establish that a prior action caused the result.

These comparisons are retrospective. Repeating the report reuses the same evidence. No replay weights, extra transcripts or new preference labels are saved. Replay cannot change a hint, choose an action or grant approval.

### Anticipating the next request

Run `umbra predict --replay --json` and look under `by_host.<host>.workflow_shadow`. This experiment never displays a suggestion or changes automatic hints. It uses the existing blind replay window. Older records lack the new categories and cannot be backfilled.

For a short direct request, Umbra ignores surrounding whitespace and skips messages with internal line breaks. It can retain two six-bit category sets. One uses keywords and one adds common phrases. A request can include investigation, implementation, verification, review, explanation and delivery together. These are rough English-language labels. They carry no authority. The experiment stores no prompt text and reads no chat files.

| Question | How to read the result |
| --- | --- |
| What happens after the request? | Compare `common_hits` over `common` in `methods` order. The controls use frequency, one category in fixed order, all keywords and expanded phrases. The first observed operation must arrive within five minutes. |
| What might the user ask next? | A prediction matches any category in the next eligible request in that stream within an hour. Compare `followups.paired_matched` and `frequency_hits` over `paired`. |
| Can Umbra anticipate the next turn’s first operation? | `ahead` freezes both the prediction from the expected request and the frequency control before the next request arrives. |
| What evidence followed? | Only the first conclusive runner check within six operations and five minutes counts. Missing evidence stays unknown. Corrections are counted separately. Neither proves what caused the result. |

Each host learns independently from earlier observations. Predictions wait for four observations of the relevant kind and abstain on ties. Unusable requests, linked events and withheld data break the chain. A zero denominator means there is no comparison yet. Replaying the same history does not add evidence.

### Preference ranking

In `umbra predict --preferences --json`, inspect `request_comparisons` → a pair → `ranking`. Only explicit, assigned direct choices qualify. Each new session for that pair discounts older votes by 10%. Repeats add no weight. A contradiction removes that session’s vote and breaks the streak.

A leader needs three consecutive agreeing sessions and at least twice the opposing weighted support. Otherwise it remains unset. The first choice in each new session is scored against the prior ranking and simple majority before updating. Tied majorities earn no hit. Compare `correct` and `majority_correct` over `evaluated`, then check `abstained`. This is a local estimate of expressed choices, never proof of authorship, a standing instruction or permission. Passing checks and agent habits do not count as votes.

## Automatic hints

In 3.1, `umbra status` shows one representative goal per client with evidence. It prioritizes qualified patterns, then the most scored comparisons. Active days and comparisons are minimums. A pattern can still be held back for poor coverage, recent misses, a stronger baseline or an unsupported action. The full breakdown remains in `umbra predict --stats --json` under `assistance.by_host`.

Run `umbra status` in a project. New Predict stores learn automatically. Upgrades keep the existing setting. If automatic hints are disabled, `umbra predict --auto` enables them for eligible managed projects in this data home. Projects default to advisory coordination. Hints require [managed mode](guide.md#coordination), which also checks write claims. Choose `umbra predict --shadow` for silent learning or `umbra predict --off` to pause. Neither changes hook permissions.

**What the agent receives.** A fixed sentence gives the observed frequency of code search, file inspection or a Go, Node or Python check. A check hint requires a request for verification. No prompt excerpts, commands, identifiers, code or paths enter the hint. Your client may send it to its provider. Other integration context has [separate privacy implications](privacy.md).

**What counts.** Each managed project, client and goal earns hints separately. A direct request in Codex, Antigravity or experimental Claude Code starts one opportunity. A long thread can contribute many. Linked requests, corrections, explicit exclusions and ambiguous sessions do not qualify. Hermes continues to collect silently. The first observed operation within five minutes settles the opportunity. Missing operations remain unknown. Time buckets use UTC days.

**When a pattern qualifies.** The rolling sample covers the most recent 512 trial records per project and client over seven days. The first blind observation seeds a goal. Score later observations against the most frequent first step for that goal, using only earlier results. Overlapping or zero-delay outcomes do not train this comparison. At most 16 observations per goal per day contribute.

- Require 30 scored comparisons across at least three active days and an observed outcome for at least half of silent opportunities.
- Require 80% accuracy overall, 13 hits in the last 16 and at least 80% support for the current step.
- Beat both simple rules by at least three hits and five percentage points. The rules predict the most common step across goals and the previous step for that goal.

**When Umbra stays quiet.** Each eligible request rechecks the evidence. Hints have a 30-minute cooldown per goal and a full day after an observed miss. About one in five otherwise eligible hints is randomly withheld. Shown turns are marked exposed and excluded from blind scoring. No timer or background service is needed.

Only the exposure flag follows a turn across commits and branches within the same client session and worktree. A Stop closes related exposure markers. Inactive streams expire after one hour. If you manually preview a withheld prediction before the outcome, `held_previewed` counts the observed result separately. It cannot score as a silent control.

Reports release the SQLite read transaction before decoding and scoring observations. If contention still prevents a write, the client can continue. The hook emits a generic diagnostic on standard error without the prompt or file path. A failed transaction cannot record its own delivery count.

Inspect `assistance.by_host` in `umbra predict --readiness --json` for the counts, gates and shown versus withheld matches. `learning`, `coverage`, `baseline`, `cooling` and `unsupported` all mean silence. Matching the next operation does not establish time saved, task success or human preference. The six broader forecast horizons and experimental policies remain in shadow evaluation. Their review criteria and `automatic_promotion` field apply only to those forecasts.

### Collection boundaries

**Codex compound reads.** For a bounded command beginning with a literal single-file read, Umbra can record a project-keyed reference to the requested source. A semicolon or pipe cannot prove that read succeeded. Requested references stay separate from observed files and never supply prediction labels. With explicit zero exit status, two to eight literal reads beneath the working directory within one checkout can confirm the first read for an all-`&&` chain or the last read for an all-`;` sequence. Mixed operators and unguarded directory changes cannot confirm a file. Use an explicit tool working directory or a guarded `cd … &&` for reliable attribution. One command still contributes at most one event.

**Working outside a checkout.** Codex and Antigravity can attribute a tool category to an explicit working directory, a native file/search target, or a literal leading `cd` or `git -C`. Keep commands simple. Dynamic paths and ambiguous roots can be skipped. The local recorder can use a short scrubbed excerpt once for the delayed association described below. It never sends that excerpt to the target agent or uses the previous repository as a default. Start in the checkout for full request and turn coverage. An executed `umbra check --host codex` can use the current Codex thread for Predict when no explicit session was supplied. This never establishes ownership or grants permission to run tests.

**What is observable.** Goal categories come from short prompt excerpts. A lookup request, an edit event and an executed shared check are different signals. A requested review is not proof that a review occurred. An outstanding item describes a possible gap, never authorization or a release gate. Supported post-tool hooks classify searches, inspections and test attempts. Only shared checks supply test results. Predict stores no commands, queries, tool output or prompt text. Host coverage varies. Hermes batches up to 16 signals on turn completion. A host with only a session start may have insufficient evidence for a forecast. An observer of another agent's test run does not create a second outcome.

**Compact task memory.** The native `umbra predict --why --json` preview builds `task_memory` on demand for the latest open, assigned stream. It requires a recognized goal, at least two same-goal observations within five minutes and an activity or check. It examines up to eight events. A review favors inspections, locating and comparing favor searches, and debugging, implementation and verification favor edits. The latest activity also survives. Other steps can disappear. Use the full report or reopen the original evidence when detail matters.

The compact JSON object is capped at 384 bytes. It includes exclusions, outstanding work and the last observed check. An edit invalidates an earlier check. A historical pass cannot establish that the current tree passes. The optional `reopen` path comes from already validated references and is dropped first if space runs out. Treat it as a lead. The view reuses the existing preview exposure rule and adds no stored summary, source text, preference candidates or agent instructions. Closed turns, including Hermes batches delivered at stop, cannot supply a live summary.

**How it ranks.** The predictor combines task priors, possible missing checks, structural test naming, existing ranked references, recent one- to three-event suffixes and recurring longer sequences. The same project's other agents have less weight. Observations decay with a 14-day half-life. A single-file edit can prepare a frequently following companion. At most three opaque references are retained per event. Explicit inspection resolves only still-tracked, eligible references with matching index and content fingerprints. They expire after five minutes. Live task state is scoped to checkout, branch, revision and actor. Historical patterns stay within a project.

**Test isolation.** The default personal Predict store excludes repositories under `~/Repos/<workspace>/labs`, `hermes-lab` and `benchmarks`, plus processes marked by `UMBRA_LAB`, `NODE_TEST_CONTEXT` or `PYTEST_CURRENT_TEST`. Predict commands in those contexts report `excluded` without opening the store. Use a disposable `UMBRA_HOME` for prediction experiments. A custom home is treated as separate, so never point tests at a custom home used for real work. For other synthetic commands, set `UMBRA_PREDICT=off` in the invoking environment. This affects Predict only. Coordination, test results and provenance are separate. Genuine shared checks still supply feedback when attributable to one active session. Standalone and ambiguous check receipts stay in coordination.

## Read a report

Start with `umbra predict --stats` and `umbra predict --readiness`. Use `--json` for field names. Neither command displays a live forecast. Opening `umbra predict` or `umbra predict --why` can mark the current stream as exposed and exclude later observations from blind scoring.

**Example with invented numbers.** An agent makes ten consecutive edits. Predict calls nine correctly. A rule that always repeats the previous action calls all ten correctly.

| Same ten graded cases | Correct | Accuracy |
| --- | ---: | ---: |
| Predict | 9 | 90% |
| Repeat the previous action | 10 | 100% |

The forecast trails the baseline by ten percentage points. One long editing session also tells us little about what happens when the task changes. Check these fields before interpreting a high score.

1. **Collection** — In `collection`, `no_request` means operations arrived without request evidence. `linked_only` means only indirect request context arrived. Neither establishes a human preference.
2. **Support** — Under `by_host → capabilities → next`, compare `evaluated` with `opportunities` and check `sessions`. Missing outcomes remain unknown.
3. **Advantage** — Read `lift` against the strongest baseline and check `median_lead_seconds`. A correct call made too late may have little practical value.
4. **Decision** — Check `missing` against the [review criteria](#evaluation). Passing them opens a review. It cannot switch on suggestions.

## Collection coverage

**Check the connection first.** `umbra status` samples up to 128 events in seven days. A confirmed pair requires an assigned request followed by a tool in the same client, session and revision within an hour. The next event in that stream consumes the request. A reset, a resumed session or a delayed link cannot confirm a pair. A busy client can fill the sample.

**Check evidence quality.** In `collection`, `tool_replies` counts typed success, missing, empty, text, other and unmeasured replies. Only the category is retained. A failed call earns no read credit. `after_tool_error` counts subsequent observed operations with a recorded error signal. Source-context bytes and observed follow-up tools measure delivery, never savings.

**Check timing.** Sequence replay splits missed changes into missed switches and wrong destinations under `timing.misses_by_target`. Completion compares changes after entering an activity with changes after repeating it. This describes activity transitions, not proof of successful task completion. These diagnostics do not affect hints.

In stats, readiness and replay, `collection` groups the last seven days by host. Retained records are either eligible or excluded. Each exclusion gets one reason in priority order. Legacy records without the required format come first, then exposed observations, then records missing attribution. Missing counters mean zero. `unobserved_hosts` lists supported clients with no retained rows. It cannot distinguish inactivity from missing configuration.

A host can have only excluded rows, only runner activity, no request, no operation or both requests and operations. Count `paired` for resolved first-operation decisions, including abstentions. Seeing both event types alone does not prove a pair.

**Requests outside Git.** When a short, single-line request explicitly targets one managed checkout directly under the starting directory or `~/Repos`, the native Codex and Antigravity hooks can record the request before a tool runs. Examples include `Sample repo: review the diff`, `Review changes in the Sample repository` and `Find the failing test in Sample.` Use the checkout name or its lowercase form. A bare name shared by two managed checkouts is ambiguous. An explicit `~/Repos/Sample` selects the home checkout. A project-relative file such as `Sample: inspect Sample/src/lib.rs. No edits.` selects only a direct child of the starting directory. A trailing action restriction still applies to the request. Absolute file paths, traversal and conflicting project names cannot supply a direct match. Resolution checks the existing managed project identity and Git root. It never scans the disk, injects guidance, grants access or creates a checkpoint for a name alone. This conservative name heuristic can miss targets or misinterpret prose. Attribution cannot prove human authorship. For reliable routing, open the project itself. Antigravity can also use a single explicit absolute working directory when workspace paths are absent. For project lookup only, Umbra recognizes the leading `/plan ` that Antigravity adds in plan mode. Other slash commands remain ineligible.

**Empty Antigravity workspace.** On the first invocation of a root conversation, a single explicit repository declaration such as `Review the Sample repo` or `Sample repo: review the diff` can bind to a managed Git root directly under `~/Repos`. A literal operand such as `Review ~/Repos/Sample` also works from Codex outside Git. The process directory, an incidental mention, a child invocation or a later read cannot establish a direct submission. The detached route contributes observation only. It cannot send source, issue hints or extract preferences.

`predict --stats --json` separates new deferred markers by `unbound_sources_global` (`outside_git` or `empty_workspace`). These seven UTC day counters describe hook delivery across the machine, not unique people or tasks. Older markers lack a source breakdown. In the dashboard, `boundary_only` is the subset of `linked` with no transferred instruction. Neither counts toward direct requests.

**Delayed context.** If the project only becomes apparent on a read, search, test attempt or single-checkout edit, a fresh marker can carry context into a managed checkout. The same host, session and starting workspace must match within five minutes. Preliminary reads outside Git preserve the deadline. Ambiguous roots cannot supply a link. Antigravity must echo the original input. A validated Codex thread can match an outside request and read when a session field is missing. A linked operation starts a sequence and counts once as a tool event. It never earns first-operation credit or contributes to inferred preferences. A standalone probe such as `pwd` or `git --version` preserves the deadline. A conflicting working directory or a compound command with multiple project targets cannot supply a link.

**Boundaries without content.** In an advisory checkout, a confirmed late match can reset the sequence without carrying a goal or preference. The same applies when Antigravity explicitly reports an empty workspace and no working directory. This requires a matching root conversation and input echo, then an absolute target. Umbra never uses the hook process directory as that conversation’s project. A changed first invocation after work can start another turn in the same conversation. Repeated invocations do not count as new submissions.

**Diagnose coverage** with `umbra predict --stats --json`.

- `unbound_intake_global` is a machine-local count across projects, separate from the current project’s `collection`. It records deferred Codex submissions, Antigravity starts, duplicates and rejected matches in seven UTC day buckets. One hook can defer and a later hook can reject the match. These counts cannot be summed into unique requests. An absent counter does not prove the desktop app sent a hook.
- `boundary_only` counts confirmed late starts without content. `linked` counts late starts with context. Neither supplies a direct request. `unpaired_operations` counts tool observations with no visible start in the same uninterrupted sequence. A gap or the report window can hide an earlier start. A Codex Desktop request explicitly marked as an app-generated next-message suggestion is ignored.
- For new direct records, `hint_channel` counts requests with a usable delivery channel and no detected action restriction. `observation_only` counts the rest. A channel still requires qualification before a hint can appear. Older records do not acquire either label.

New records expose `turn_starts` for accepted direct and linked starts. An explicit “New task:” or similar opening clears earlier task state without grading the prior intent. A recognized objective after Stop also starts fresh even if the goal category repeats. Ordinary follow-ups may still grade the prior intent. `task_resets` counts the explicit and same-goal task boundaries separately from goal changes, corrections and linked starts. These counters never create independent sessions or backfill old records.

`umbra predict --stats --json` also reports `delivery` by host for the current UTC hour and 167 preceding hours. Each candidate reaching the project recorder is accepted as an episode or rejected (for example a duplicate invocation, reversed timestamp or unassigned check). Stops themselves are control messages. Batched Hermes operations count individually. This diagnostic is separate from eligibility and includes no request text, session IDs or paths. Up to 2,048 hourly buckets share the existing storage cap. Expired buckets disappear on read and are pruned on writes. Project forget removes them. Nothing is counted for disabled collection, protected labs or hooks that never reached the recorder. Missing counters are inconclusive.

### Diagnosing a missing host

For the active personal store, native replay reads the default Codex and Antigravity hook files up to 128 KiB each. `hook_coverage` compares Umbra commands and matchers with the bundled templates. For literal tool lists, `unmatched_observation_tools` counts missing supported read, search and command names. A custom matcher may be intentional. Configuration cannot prove a client loaded, trusted or invoked a hook. Compare with `--stats` delivery rejections and replay action counts. Unknown tools and ambiguous paths can be skipped before reaching the recorder. Hermes uses its own adapter. Its batches require an active session and cannot recreate forgotten activity.

- **Claude Code** uses the parent session and explicit checkout. Child events carrying an agent ID are excluded from parent prediction signals. Managed edit checks still run. Coverage is fixture-tested only.
- **Codex** reports prompt submissions in the active checkout. An explicit tool location can identify a different checkout for that operation alone. Check that the PostToolUse matcher is trusted after an upgrade. For request coverage, open the repository itself as the workspace. A missing session ID on a read can use a valid Codex thread ID unless another supplied ID conflicts. This fallback cannot claim a writer reservation.
- **Antigravity** starts a session once. The first model invocation with a prompt in a single unambiguous workspace can supply a missing request. Repeated invocations are ignored. After an operation, a distinct first invocation can also capture a follow-up with the same goal. Multiple workspace folders must resolve to one checkout. A Stop separates turns. Subagent invocations and ambiguous workspaces are skipped.
- **Hermes** requires an approved alias and a participating workflow. Its adapter suppresses predictions under test markers, isolated data homes and explicit opt-out. A missing alias is not permission to discover or open other repositories.

Review the installer preview before upgrading existing hooks. A standalone Codex matcher from the original installation can be upgraded automatically. Custom or shared matchers are left untouched. Restart clients after updating their configuration. Test with disposable home directories and repositories. Do not submit fake requests in a production checkout to improve coverage.

## Replay challengers

Only `umbra predict --replay --json` runs the [challengers](../src/predict/reports/challenger.rs). Inspect `by_host → decisions → holdout → experiments`. The training prefix is 70% of recorded decision events. Only new sessions with forecasts issued after that prefix enter the comparison. Separate the next request, first operation and subsequent operations. The request author is unknown.

| Policy | What changes |
| --- | --- |
| `exact` | Update full-context counts as labels resolve. This controls for learning from more observations. |
| `hierarchical` | Start with a uniform prior and refine by role, previous signal and exact context. Each level inherits four observations distributed according to its parent. |
| `adaptive` | Blend frozen and recent forecasts equally to start. After a resolved case, multiply each weight by the exponential of its negative Brier loss, normalize and redistribute 5% uniformly. |

All three keep the exact-context minimum support and uncertainty gates. Disallowed choices are excluded before normalization. The recorded model retains its own reliability check. No replay data is saved or used for promotion.

- `brier` includes silent cases. Lower is better. Compare this with correct, wrong and silent counts. Sum of correct lead seconds divided by correct calls gives mean lead where measured.
- `comparisons` pairs each challenger with recorded at the smaller call budget. `incremental` compares pooling with online exact counts and adaptive weighting with recent counts. Each pair has its own denominator. Missing comparisons have no shared positive budget.
- `preparation` simulates one read slot per operation and policy. Only a ranked search or inspection above two-thirds qualifies. This models a wasted read costing twice a match. Under five seconds of lead counts as late. Otherwise a matching action category counts as matched and a different one as wasted. These are hypothetical actions, with no file access, measured savings or change in permissions.

### Two-operation preparation

Replay leaves live forecasts unchanged and adds `experiments.lookahead` to the existing holdout. Both strategies may select at most one hypothetical search or inspection. The one-step control uses the frozen forecast. The two-step version adds the probability of reaching the same read category through a different read, using a supported, ranked successor. It stops at an edit, attempt or check. It never invents a test result or reads a file.

Both are graded over the same horizon. A matching first or second read must have 5–300 seconds of lead. Missing or incompatible continuations after a different read are ungraded. Compare matches, wasted calls, late calls, idle decisions and ungraded counts together. A category match says nothing about the usefulness of any particular file. These simulations do not change readiness, grant access or initiate preparation.

## After a failed check

Use `umbra predict --replay --json` and inspect `by_host → recovery`. This [comparison](../src/predict/reports/recovery.rs) runs entirely in memory. No suggestion is displayed and nothing is promoted. Only fresh, attributed Python, Go and Node failures with runner evidence are eligible. Failures before this recording format have no candidate snapshot. An inconclusive check supplies no pass or fail label.

- **Evidence at the time.** A failure can offer the first runner-validated file, the file behind an existing prepared range, both or neither. The recorder uses the same checkout, branch and revision. It never opens source to run this comparison. For explicit single-file reads, the hook can pass a short relative path to the local recorder. Only keyed targets survive in the active stream. Episodes add availability and match flags, timing and an optional byte count. Indexed bytes can be referenced more than once.
- **Outcome.** Compare the first identifiable inspection within eight events and five minutes. Searches may intervene. An ambiguous inspection, edit, attempted test, new check or turn boundary ends the opportunity. An unknown result remains ungraded, including category-only Hermes reads. A match is an observed file target, not proof of line use, correctness or time saved. A separate table groups the next action by the subsequent same-profile check outcome in that window. This associates events without assigning a root cause.
- **Controls.** Compare silence, receipt only, prepared only and both fallback orders. Each can choose at most one file. A match at least five seconds ahead earns one point, a wrong file costs two, late matches and silence earn zero. Check ungraded counts alongside net points. Identical choices on development inputs are scored once with the simplest representative. Silence wins a zero tie.
- **Validation.** Split separately per host and profile near 70% of opportunities in chronological order. Development outcomes must finish by the cutoff. Holdout sessions must start strictly later. Exclude overlaps and reject reversed clocks. Each side needs at least 12 identifiable reads across three contributing sessions. Freeze the development winner and report its holdout lead and results against silence and the receipt rule. A positive delta beats both controls on this proxy only. Repeated replays may reuse the same data. They do not establish independent replication.
- **One file or two?** In each eligible profile, `evidence_width` simulates keeping both distinct targets unless at least 12 timely reads across three development sessions unanimously favor the runner or the prepared file. A read of neither breaks unanimity. Repeated references to the same file count once. On later sessions, `retained` and `lost` count first reads 5–60 seconds later that the pair could cover. Reads of neither, unknown outcomes, inconsistent flags and reads outside that window stay separate. These counts measure file coverage only. The replay sends no evidence and makes no estimate of saved tokens or calls.

A project forget removes Predict data including pending comparisons. Late Hermes batches need an open stream. Forget and pause/resume also invalidate earlier unbound cross-workspace markers because the destination was unknown at submission. This leaves other projects' stored histories intact. Checkpoints, lessons and host session metadata have separate retention policies.

## Offline policy research

Run `umbra predict --research --json` when you want to compare alternatives. It never runs from a hook, changes a live forecast or counts toward readiness. The [search](../src/predict/reports/research.rs) uses only assigned decision events from the last seven days. It skips exposed sessions and rejects reversed event order. It separates hosts and grades next request (author unknown), first operation and subsequent operations independently.

1. Freeze training counts at the 60% event boundary. Select on the next 20% and grade the finalist on the last 20%. A later partition requires both a new session and a prediction issued strictly after the boundary. Each partition needs 12 graded cases across three sessions. `insufficient` means accuracy is unknown.
2. Compare 16 fixed policies. Use exact context, previous signal alone or pooled counts with prior strength 2 or 4. Cross these with no decay or a two-day half-life and confidence floors of 55% or 70%. Even pooled policies require local support. Check masks, probabilities, support and abstention across a finite set of boundary cases and again on each forecast. A failed check or expired three-second computation budget discards the run.
3. Count one point per correct call, subtract two per error and score silence as zero. Among equal top scores within 0.005 of the best Brier score in that group, prefer the simpler policy. Compare its final results with frozen exact counts and the recorded forecasts. Mean lead is in seconds per correct call. These scores measure predictive behavior only.

Only completed comparisons write aggregate results. The shared Predict database keeps up to 64 summaries across all projects within the existing 128 MiB cap. The report shows up to three previous summaries for this project. Summaries expire after seven days and are pruned on subsequent saves or cleared by `--forget`. While a summary is retained, the same host and role need fresh final sessions after its timestamp. Training and development windows may overlap between runs. No raw examples are archived, so exact reproduction requires the same input snapshot and policy version.

## Evaluation

See the [evaluation protocol](predict-roadmap.md) for decision forecasts, confidence, abstentions and replay experiments.

**Shadow evaluation.** Look under `by_host → shadow_value` in `umbra predict --stats`. The replay view also shows these recorded measurements. No background worker, extra model call, checkout scan or speculative test is launched.

- **Preparation.** When the existing ranked lookup or structural test lookup supplies tracked files, index one range of up to 32 complete lines and 4 KiB from the first eligible buffer. Skip distant or oversized lines. Persist coordinates, keyed fingerprints and counters only. Manual `--why` resolves the range after validating the current file. A match means the next edit included that file. It cannot establish that the agent read the range or saved tokens. Timing measures range indexing alone.
- **Risk.** A tracked single-file Python, Go or Node edit or a verification request with a ranked tracked file predicts the outcome of the next matching executed shared check. Another edit replaces it. Mismatched, inconclusive, exposed and unassigned observations do not train it. New requests, resets, eight successors or five minutes bound both experiments. Ordinary shell test attempts cannot supply results.
- **Selection.** Estimate failure rates with one pass and one failure of smoothing after five effective observations. Compare the project, host and profile baseline with its goal-specific variant on the same cases using squared probability error (Brier score, lower is better). Favor the variant only with at least 7.5 effective paired observations and more than 0.02 mean improvement. Both continue scoring so the choice can reverse. Evidence decays by 5% per update and halves every 14 days.
- **Simulation.** A risk estimate of at least 60% counts as a hypothetical warning. Five seconds before the recorded check result counts as timely, even if the check had already started. These are experimental thresholds. No warnings are sent. Actual time saved, tokens saved and prevented failures remain unknown.

**Next request.** On Stop, Predict ranks a small set of objectives using a fixed workflow baseline and time-decayed follow-ups from the same project and agent host. It abstains on near ties. No background model, prompt completion, chat injection or automatic action is involved. Only fixed labels and existing keyed references are used. The first recognizable objective in the next positive request clause provides a coarse label. This is a heuristic, and the person or process behind the request is unknown.

Use `umbra predict --stats` to see `pending_intents` and each host's `next_intent`. A follow-up must arrive within 30 minutes in the same session, checkout, branch and revision. Missing follow-ups, manual previews, corrections and unknown labels cannot earn credit. Compare hits with baseline hits on the same graded cases. Coverage is the fraction of recognized follow-ups graded. The personalized count records departures from the baseline. These are recorded outcomes, including in the replay view. A hit proves neither usefulness nor time saved.

The `next_intent.paired` comparison includes only graded requests where both forecasts were present. A win means only the candidate was correct. A loss means only the baseline was correct. Both rates use the same `scored` denominator and are null without a comparison. `unpaired` counts graded requests missing a baseline. Check coverage alongside these rates. Matching a category does not establish that the user wanted a suggestion.

**Coordination signals.** At turn end, inspect at most 12 recent streams from other hosts in the same scope, active within five minutes. Shared targets, possible overlapping edits, duplicate checks and possible review handoffs are hints. Gates record exclusions, approval-sensitive operations, coordination needs and unresolved checks. A candidate grants no authority. Gate and peer counts describe forecasts that received a follow-up. Hosts that only emit a prompt at session start may contribute pending forecasts without any graded follow-ups.

**Ordered paths.** A branch is a possible sequence of three observed actions within five minutes. Predict learns completed sequences within a session and revision, grouped by project, agent, goal and preceding signal (including the result of a check). It ranks up to three alternatives from at most 32 recent patterns with at least 1.5 decayed observations each. No percentages are inferred from rank. A recognized goal change, correction or change in exclusions clears pending credit, file hints and outstanding steps. Unrecognized changes can still be missed. A closed turn hides branch previews.

**Attribution and outcomes.** In `--stats`, each agent's `outcomes` separates lifecycle, request, tool and runner events. A request does not identify a human author. Repeated operations may collapse into one observation. A correction marks a boundary and records the preceding action category when available. Only attributable, typed runner results contribute passes and failures. The report groups checks by the last three steps and looks back at most eight events and five minutes for a failure followed by edits and a passing recheck in the same profile. These associations cannot establish causation, task completion or a handoff between agents.

**Comparing policies.** Under `by_host`, `trajectories` grades exact ordered matches against complete windows. Compare hits per opportunity alongside coverage and conditional top-one and top-three accuracy. Empty windows supply no evidence. The repeat baseline repeats the preceding action. On-demand `--replay` also evaluates a cold model and a frequency baseline pooling goals within each agent, using only completed earlier paths. The pooled baseline ignores decay as well as goal. These alternatives test forecasting strategies on recorded behavior. They cannot tell us what would have happened if an agent had taken other actions. Legacy rows lack ordered forecasts and are excluded from these metrics. Branches remain experimental and cannot trigger promotion.

**Reading the report.** Use the seven-day `by_host` breakdown. The legacy `scores` counters include partial windows and older formats. Strict scoring uses assigned, unexposed observations in the supported format. Immediate and next score the first successor within 5 and 30 seconds. Workflow and session require 3 events within 5 minutes and 8 within an hour, respectively, with a hit anywhere in that window. File (top three) and profile score the next observed edit or typed check within eight steps and five minutes. Coverage is graded forecasts divided by observable opportunities. Lead time is the median delay to a hit. Baselines use the same cases and include repeats, common actions, previous targets or structural references where applicable.

**Review only.** Per project, agent and capability, require 1,000 eligible events for the agent, 200 graded forecasts, 20 contributing sessions, 20% coverage, positive median lead and an advantage over each baseline. Minimum accuracy is 75% for actions, 65% for files and 85% for check profiles. Session means minus two standard errors must also clear accuracy and lift thresholds. These are screening heuristics. A review candidate stays silent. Human intent and the benefit of intervening remain unmeasured.

**Replay and preferences.** Replay runs only on request, in recording order, with retained features and an empty model. It can differ from live forecasts with older history. Manual previews exclude subsequent observations until a reset. Repeated direct request labels become descriptive candidates after three sessions. They never set permissions or override a current instruction. Project controls come directly from coordination settings and valid test grants.

**Explicit choices in native shadow mode.** The native CLI automatically recognizes short, complete requests such as “I prefer small patches over full rewrites.” A standalone “I choose small patches” or “I prefer small patches” also counts. A generic “yes” does not identify a choice. The three supported pairs are concise answers versus detailed answers, small patches versus full rewrites, and testing as we go versus testing at the end. Either order works. Only the chosen category enters the existing episode. Linked text, missing session IDs, tool results and repeated actions cannot supply comparisons. Direct requests can also come from automation, so authorship remains unknown.

Run `umbra predict --preferences --json` to see `request_comparisons` when present. It replays the project's last seven days of unexposed comparisons. For each pair, the first choice per session counts once. Three consecutive agreeing sessions yield a shadow candidate. An opposite choice breaks the streak. A conflict within a session retires that vote and clears the streak without rewriting earlier scores. Each new session is scored before its vote enters the history. Compare correct predictions with prior majority on the same opportunities, counting majority ties separately. Check abstentions before interpreting accuracy. These scores never enter readiness, guidance or permissions. No extra database, background job or model is needed.

Linked requests contribute separate `linked_instruction_signals` and `linked_correction_signals` in `--preferences`. The one-shot marker checks a per-marker digest of the short input before tagging. Clipped, multiline, changed or redacted inputs cannot supply linked labels. Only complete constraint clauses from the existing vocabulary qualify. Quotation and ambiguity filters are conservative and cannot establish who wrote a request. Predict stores categories only. A linked signal stays on its tool event, never contributes to inferred preference candidates and cannot change forecast scores, permissions or the current task. Missing signals mean unknown preferences.

## Storage

A private SQLite store under `$UMBRA_HOME/predict` has a global 128 MiB budget, including rollback space. Main pages stop at 48 MiB, reserving space for a full rollback journal and overhead. No WAL, disk temp tables, per-project files, logs or automatic backups. Limits of 512 streams, 16,000 episodes and 16,000 aggregate patterns apply across all projects. Expired rows drop out at 1 hour, 7 days and 90 days respectively. Reclamation runs in small batches on access. No background timer runs when idle. Stored fields are timestamps, fixed categories, scores, flags and keyed identifiers. Existing provenance and checkpoints have their own retention. A busy, full or invalid store can drop observations. Normal coordination remains independent.

## Comparing next-tool models

Run `umbra predict --replay` and open `by_host → challengers`. This measures which tool category follows an observed tool or runner action when both occur in the same session within 30 seconds. It does not predict whether a user will ask a question, or establish whether an action was helpful.

Each host trains independently from eligible project history in ingestion order. A forecast is frozen before the next observation arrives. A reset, a different kind of event, an invalid time interval or a gap in blind evidence breaks the sequence. Exposure or missing attribution breaks pending comparisons for that host. The model never trains on the withheld event.

- **Repeat** chooses the previous category. **Frequency** uses the host’s recent action distribution.
- **Bayes** uses up to three prior actions. Shorter contexts contribute four pseudo-observations to stabilize sparse sequences.
- **Linear** updates a five-class softmax model after each scored pair. Both learners use 156 context slots and a two-day half-life. All training state is discarded after the report.

Compare hits on the same denominator. The top level uses all eligible pairs. The `matched` section uses only pairs where the recorded policy also predicted one of the five categories. A lower multiclass Brier score means better probability estimates. A null score means no graded cases. Check both cases and sessions before interpreting differences. These results cannot change the live policy or grant permission.

### Which evidence helped?

In native replay JSON, open `by_host → challengers → grounding`. These five [CAFT-inspired comparisons](https://arxiv.org/abs/2602.02977) reuse the same blind sequence. Each pair scores the left and right alternatives as `base` and `candidate` on identical cases. A gain corrects a miss. A loss spoils a hit.

- **Task and action.** Compare the combined forecast with either input alone in `goal_vs_joint` and `local_vs_joint`. Unrecognized goals count toward `missing_goal` and skip these comparisons.
- **Check evidence.** `profile_vs_check` adds the observed result to a forecast that already knows the goal bucket and runner profile. Only recorded Go, Node and Python runner passes and failures qualify.
- **Sensitivity.** `check_swap` flips only the result after both outcomes have prior examples in that bucket. It counts changes to the top choice and averages the probability mass redistributed. The hypothetical result never trains the model. Sensitivity alone cannot establish accuracy or causality.
- **Memory.** In an eight-action window under one known goal, compare the current non-check action alone, with the most recent distinct non-check action, and with a distinct goal-focused action when available. `different_selection` isolates disagreements between the latter two, including dropped history.
- **Shortcuts.** `frequency_vs_full` splits repeats from switches. Always repeating would hit every repeat and miss every switch. Look for gains on switches across independent sessions before crediting the added context.

Zero cases mean the comparison remains unmeasured. Replay discards these counts at exit. Hooks, collection, readiness and promotion rules stay unchanged.

### How reliable is the next action?

Use `umbra predict --replay --json`. Under `by_host → challengers`, `sessions` counts distinct recorded conversations contributing pairs. `streams` counts the checkout, branch and revision contexts they span. A long conversation can cross many commits.

Open `intelligence` for three separate views of the evidence.

- **Behavior.** The transition table counts adjacent operations. Inspect edits followed by test attempts or runner checks, failures followed by investigation, and investigations followed by edits. A direct review request immediately following an edit in the same stream has a separate five-minute window. It cannot establish that a review took place.
- **Runner outcomes.** Only passed and failed runner checks with a known Go, Node or Python profile contribute to the corresponding counts. Other check records stay separate. For outcomes after a particular sequence, use the existing host-level `outcomes` report. A passing check alone cannot explain which edit helped.
- **Requests.** Direct and linked observations are separate. Only complete, explicit comparisons from assigned direct requests enter preference scoring. Authorship remains unknown. An instruction, correction, or repeated action never grants approval.

**Switches and runs.** Replay counts consecutive identical actions as a single run until a switch or a sequence boundary. It keeps the active length per stream and sums time between repeated actions. Check `events − runs` against `repeat_hits`. The original records stay intact. `next_distinct` forecasts the destination given that a change occurs, using only earlier observed exits from that action. It abstains without history. With only two action categories, switching can leave just one possible destination.

**Model selection.** On the first 70% of eligible host events, replay scores frequency, repeat, Bayesian, linear and grounded forecasts by multiclass Brier loss. Each prior action uses its own winner after 20 training pairs and the host winner otherwise. Replay freezes that choice for the remaining events. The underlying predictors still learn in order after each answer. The evaluation excludes conversations seen in training and pairs without verified session separation. Compare `selection.all` and `selection.switches` with their own baselines. Only `matched` includes the recorded live forecast. Zero test cases mean the selector has no independent estimate yet.

No selector, run history or extra model persists. These reports cannot change live ranking, readiness thresholds or permissions.

### Hermes research in shadow mode

The optional Hermes adapter can observe paper search, web search, page reads and calculations outside a repository. A participating profile records one row per completed turn with up to 32 tool and result labels, in callback order, and a completion timestamp. No queries, answers, URLs, paths or session identifiers go into these rows. The profile file rotates at 64 KiB. Replay considers at most seven days. Test markers, isolated homes and explicit opt-outs disable writes. This stream is separate from project Predict and cannot change its readiness, approvals or behavior.

On demand, research_replay scores each turn before learning from that turn. It compares next-tool hits after the previous tool and result with a frequency baseline. It also estimates whether the chosen tool returns usable data given the previous step. The comparison uses the same tool's historical result rate, with four observations of smoothing toward that rate. Lower mean Brier score is better. Cold turns, single calls and transitions across turns supply no scored pairs. Retry and switch counts describe observed paths. A nonempty result does not prove correctness, user satisfaction or a benefit from switching.

### Diagnosing collection

In native replay, open `by_host → challengers → intelligence → collection`. It uses the existing seven-day blind window. No client polling or extra database is needed.

- `routes` counts accepted observations by source. Direct prompts can come from UserPromptSubmit, SessionStart, PreInvocation, an explicitly named managed project outside Git, or a validated Codex thread fallback inside a managed checkout. Older requests may lack a route.
- Native reads and searches, recognized shell commands and Hermes batches have separate counters. An Antigravity edit with echoed input is `edit_echo`. The echo alone never earns direct request credit. Edit-only delivery is a coverage warning. It cannot establish that the client performed no reads.
- `request_sessions` and `multi_request_sessions` count original conversations with direct requests. `task_starts` counts the first such request per conversation plus subsequent task boundaries. Goal changes are shown separately. `first_operations` and `task_first_operations` require the immediately following observation in the same uninterrupted stream within five minutes. They include unranked operations. A task segment never supplies a new independent holdout session.
- After observed work, a distinct first invocation can replace an open request even when its goal is unchanged. Repeated invocations stay suppressed. Codex thread fallback requires a valid, nonconflicting thread ID and grants no writer rights.
- Hermes callbacks live in the client process. A repository turn opens on a direct request and delivers up to 16 observations at completion. A closed stream ignores repeated batches. An entirely stale nonempty batch cannot close a newer request. Empty batches have no timestamps. Keep client-side turn matching in place. Exiting the client needs no persistent listener. A quiet research session need not produce repository events.

- `operation_sessions` separates conversations with one kind of operation from mixed ones. Edit-only conversations are a subset of the first group. `without_direct_request` overlaps both groups. A linked prompt still counts as indirect.
- `task_windows` follows a direct task start for up to five minutes in the same stream. A new request, missing evidence, a linked operation or a discontinuity ends the window. For adjacent comparable starts, compare the first operation with the previous one. This measures repetition within a conversation. It adds no independent samples.
- Among worked windows, count only the first conclusive Go, Node or Python runner result. A correction immediately following the work can overlap a check result. Neither proves the task succeeded or that a suggestion would have helped.

In `--stats`, `shared_reuse` counts completed checks joined by another caller over the same hourly window as `delivery`. Each joined profile counts once per call, including in mixed groups. No counter appears until a qualifying result arrives. Joined results create no prediction episodes. Reuse measures shared work, with no estimate of time saved.

For a clean diagnosis, compare these counts with delivery and hook coverage. Configured hooks cannot establish what a client sent. Absence of an event cannot identify its cause.

### Shadow assistance

Native replay adds `by_host → challengers → intelligence → assistance`. It asks whether the next **action family** was predictable. It cannot establish whether someone needed help or would have welcomed an interruption. No hook, new storage, model call or readiness change is involved.

| Situation | Next step counted as a match | Evidence available before the next step |
| --- | --- | --- |
| Tracked edit | Test attempt or check | Edited file identifier |
| Failed runner check | Search or inspection | Failure from a known Go, Node or Python runner |
| Search followed by inspection | Edit | Inspected file identifier |

Each host learns counts from the first 70% of blind events, then freezes them. Only conversations absent from that prefix enter evaluation. Compare `situation_brier` with `action_brier` on the same resolved cases. Lower is better. The baseline knows only the last action. Both use one added hit and one added miss. Fewer than 20 prefix pairs for a situation gives no comparison.

The simulation waits unless the situation predicts a match more than half the time with enough support, a direct request is in scope and its restrictions permit the step. It simulates gathering when evidence is missing and preparation otherwise. Neither branch runs a tool. A file identifier establishes a reference, not the relevance of its contents.

- `issued` counts opportunities including waits. A missing follow-up, break in continuity or delay over five minutes leaves the outcome unresolved. Coverage is the fraction of resolved cases that did not wait.
- `need_hits` counts matching next actions after gather or prepare. `timely_hits` requires 1–30 seconds of lead. `grounded_hits` also requires evidence at decision time. A mismatch counts as a false alarm. A match after waiting counts as a miss even when waiting was required.
- `simulated_handoff` covers all issued opportunities. Within the same stream and conversation, replay combines the receiving step’s exclusions with the latest direct request’s fixed restriction labels for up to five minutes. Read-only and ask-first block edits. Excluded or deferred tests block verification. Local-only and dependency limits survive without authorizing anything. `restored` counts opportunities missing at least one original label. `plan_changed` counts otherwise likely steps withheld only after restoration. No actual delegation or compliance is inferred.

A new request replaces the snapshot. Resets, linked text, missing observations, clock reversal and session breaks discard it. Missing request context always means wait.

### Five questions for shadow replay

Under each host’s `challengers.intelligence.assistance`, four comparisons use the same conversation split as shadow assistance. They run during replay. They never inject context, stop a check or change a permission.

| Question | Where to look | How to interpret it |
| --- | --- | --- |
| Does intervening work predict the next request? | `signals.attention` | Compare context, request alone and the recorded baseline on the same direct follow-ups within 30 minutes. Both learned choices need at least five observations and a unique leader. Linked requests, corrections and redirects do not count. The category cannot establish authorship or preference. |
| When does a repeated failure resolve? | `signals.progress` | Compare warning on every repeat with skipping repeats after edits. Count both recoveries and missed failures. Each consecutive pair of checks must share a known runner profile and fall within eight steps and five minutes. A profile cannot identify the underlying error. Unresolved cases stay separate. |
| Would less help be better? | Each situation’s `reduction` | With at least 20 permitted training pairs, simulate withholding proposals when timely matches (+1) fail to outweigh other calls (−2). Review timely hits lost alongside incorrect or late calls removed. A positive net change is a simulation result. |
| Which two references would help next? | `signals.residual_memory` | Compare the two most recent distinct references against keeping the newest and one selected by task focus. Count wins and losses on the same later references. Replay looks back at most eight steps and five minutes, stops at unidentified edits, and reads no file contents. |

The fifth question is whether to retry a losing policy. In `predict --research --json`, each evaluated role’s `rejection_memory` records a 16-bit mask of policies that lost to the development baseline. A compatible prior mask in the same project, host and role breaks ties only after the current development score, cost and Brier score agree. Check `tie_changed` for an actual change. Final evaluation scores never decide the winner. Masks expire with existing summaries after seven days or eviction under the 64-summary limit.

## Evidence boundaries

A prepared file is a candidate. Only an observed inspection with a resolved file target can ground a file match. Older rows without that evidence stay ungraded. The store uses project-keyed identifiers. A tool after a closed turn starts a fresh sequence.

To clear a pending check, the expected profile must have run, passed at least one test and skipped none. A combined pass must include that profile and satisfy the same conditions for every suite. A shared result seen by an observer does not count as a new execution.

Frozen holdout comparisons exclude forecasts issued at or before the training cutoff, even if the answer arrived later. If timestamps move backward, replay suppresses later comparisons. Check `sequence_replay.integrity.timestamp_reversals` and `later_suppressed` in the JSON report. Late evidence decays to the newest observation and stays unavailable to forecasts made before that observation. Offline policy search removes exposed sessions before setting its time windows. None of these reports enables suggestions.


## Comparing forecasts with simple rules

In `umbra predict --readiness --json` and `--replay --json`, inspect `by_host.<host>.capabilities.<horizon>.selector`. This is a local simulation over the same graded forecasts. It changes no agent actions, baseline scores or promotion criteria. No model runs and no selection history is saved.

For each host and horizon, compare the available simple rules on the last 128 settled cases. Start with the first rule on ties. Prefer the recorded forecast after at least 20 cases if it leads the best available rule by at least three hits and five percentage points. Use it immediately if no rule has a candidate. A result enters the comparison only after its full window resolves and the timestamp advances. Reversed clocks suppress this comparison. `choices` counts decisions, and `lift` compares accuracy against the best single baseline over the whole sample. A tie does not show personalized value.

Outside Git, an explicit managed project can be named by a request such as “Review the latest Sample changes.” A single versioned release target such as “Release Sample v1.2.3” also qualifies. Ambiguous targets stay unassigned. The collection report separates `named_requests` from tool-linked context and `edit_echoes`. A tool echo alone never counts as a new prompt. Antigravity uses a project-keyed digest of the scrubbed excerpt and session for equality checks in short-lived stream state. It is absent from episodes and reports. Requests differing only beyond the excerpt may be indistinguishable.

### Frozen public GRU

In `--stats` and `--replay`, `sequence_replay.by_host.<host>.public_gru` scores a 24-unit GRU trained on public action categories. The original `gru` control remains separate. Only consecutive search, inspection, edit and test-attempt pairs within 30 seconds qualify. A check clears public state. Each stream restarts after 48 inputs, and gaps, exclusions and new tasks isolate sequences. No training records, weights or preferences are sent anywhere.

Compare hits against repeat and linear on the same cases. A surprise means the observed class had under 10% probability. The Brier score sums squared class errors, lower is better. Simulated net awards one point for an exact predicted switch above two-thirds probability and charges two for a wrong one. Silence scores zero. It cannot measure time saved.

The first 70% of eligible observations form the training prefix. Later scores require a session absent from that prefix. The two transition tables freeze at the split. One counts all transitions, the other skips repeats after four identical inputs. Both grade the same later observations. Empty samples provide no evidence. No result changes live suggestions.

The attention report compares focus inferred from work with repeating the current objective on identical follow-ups. Each explicit comparison also has a scoped replay. Three agreeing sessions for the same objective within 48 hours qualify a prediction on the next independent session. Conflicts cancel a vote. The latest explicit choice across objectives is scored on exactly those same predictions. Unknown objectives abstain and stay outside the scoped sample. Neither measure changes instructions.

Each host’s `verified_outcomes` compares the last result, a transition rate and an action-conditioned rate on later sessions absent from the first 70% of events. Only typed runner receipts count. The action rate borrows four observations from the transition estimate, so sparse cells fall back to that control. Brier loss is lower for better probability estimates. This measures risk conditional on running that profile. Recovery separately records the first recheck within eight actions and five minutes after failure, with and without a tracked edit. A pass after an edit does not prove the edit caused recovery.

### Timing and intervention

The recovery replay compares silence, preparing candidate references and one hypothetical hint at failure time. Two distinct targets suppress the hint. A matching first read 5–60 seconds later earns one proxy point. A wrong, late, stale or interrupted suggestion costs two. Missing reads remain ungraded. Preparation counts attempts and timely matches separately, with no assumption about time saved. The simulation sends nothing. Existing assistance reports count observed first operations in that same time window separately for shown and withheld trials, excluding previewed controls. Neither timing nor prediction accuracy establishes a causal benefit.

### Local calibration

#### Does task context help?

`public_gru.routing` compares the frozen model (`public_gru.later`), a project correction (`routing.project`) and a task correction (`routing.task`) on the same later sessions. Each client is independent. Only eligible pairs from the first 70% of events fit the corrections. The remaining sessions qualify only if absent from that prefix. Both tables disappear when the report ends.

The project table groups by the current operation. The task table also uses the goal known when forecasting. Both use the bounded probability adjustment below and require 16 pairs from at least three sessions. For a supported task with *n* pairs, its weight is *n / (n + 16)*, with the rest from the project estimate. An unknown task falls back to the project, then the frozen model. Compare wins and losses against frozen predictions, switch false alarms, destination hits and Brier scores. Low support means the rankings often coincide.

`routing.evidence` counts predicted switches to search or inspection above two thirds confidence. It predicts an operation class. It never opens files. `following_checks` links the latest graded task candidate to the first subsequent check in the same stream within five minutes of grading. Only verified Go, Node or Python runner outcomes count. Unknown checks consume the link. Gaps, task resets and session changes discard it. A match means the next action agreed with the candidate. Outcomes describe association only. No recommendation was delivered by this experiment.

Read `public_gru.model` to identify which forecast the local layer adjusts. Public packages use [Compact](../MODEL_CARD.md). The matching object under `public_gru` holds the scores below. The top-level frozen baseline always uses the same compact weights. Unsupported prediction heads are omitted.

Within each project and host, a small table compares actual and expected action counts during the first 70% of replay. Buckets separate the previous action, pace and latest typed check result within five minutes. After 16 examples, each score is multiplied by (observed + 8) / (expected + 8), limited to 0.5–2, then normalized. Unseen contexts use the original probabilities. No local table survives the report.

Compare `personalized_later` with `later.next` on the same sessions absent from the training prefix. `adjusted` counts supported opportunities. A high-confidence change above two thirds earns one simulated point if correct and loses two otherwise. Silence scores zero. Compare issued, rewarded, false alarms and exact switch hits together. Replaying an overlapping window does not add independent evidence. No forecast triggers a tool or changes hint eligibility.

### Reading the shadow comparisons

These measurements are computed on demand. They do not train a live policy or authorize actions. Each model is scored on the same eligible transitions. The compact distribution carries one model. An internal build can compare more than one without changing collection.

| Question | Evidence | Interpretation |
| --- | --- | --- |
| Will the action change? | `switch` | Detected plus missed equals all actual changes. Wrong destination counts detected changes with an incorrect next action. |
| Which action if it changes? | `destination` | Score the best alternative only on observed changes with positive alternative probability. This diagnostic knows a switch occurred. It cannot be used as end-to-end accuracy. |
| Would a confident suggestion help? | `policies` | Compare silence with forecasts for a different action strictly above two thirds or 80%. Compare precision with mean confidence, and check issued counts and simulated net. |
| Is the behavior personal? | `supported_later` | Repeat the local comparison requiring at least three distinct prefix sessions and 16 examples in that context. Otherwise use frozen probabilities. This limits single-session conclusions. It does not balance session sizes. |
| What was explicitly preferred? | `later_preferences` under replay request comparisons | Freeze the discounted ranking at the split. Score only the first eligible choice per pair in each unseen session. No tools, linked requests, exposed turns or omitted observations count as votes. These are request proxies, never permissions. |
| What worked? | `verified_outcomes` | Compare typed runner results within five minutes. The edit-context estimate conditions on whether a tracked edit intervened. After a failure, read counts with and without that evidence separately. Neither is a causal estimate. |

A lower Brier loss indicates better probability forecasts. Missing evidence gives null rates or zero evaluated cases. A simulation can reward fewer mistakes while missing useful opportunities. Always check coverage and compare independent windows before drawing conclusions.

## Desktop report

Run `umbra predict --dashboard --json` from any directory for the same account-wide snapshot used by the optional [Hermes panel](../integrations/hermes/README.md#desktop-review-panel). The command reads existing stores without creating, migrating, training or marking forecasts exposed. It works offline and accepts no path or query from the panel.

Schema 1 keeps `linked` inclusive for compatibility. Use `linked_context` for delayed context and `boundary_only` for starts without context. Request routes include exposed traffic, which stays out of blind scoring.

Schema 1 includes the capture time, global configuration, availability and truncation flags, and fixed client keys under `agents`. Per-client values include observed actions, graded hits, change counts, request signals, prior CLI previews, check outcomes and grouped review prompts derived from checkpoint categories. No file paths, project names, session IDs, transcripts or arbitrary agent text are returned. Times, turn numbers and activity counts can still be sensitive.

The rolling seven-day limits are 10,000 prediction events and 500 nonempty checkpoints across all clients. Each store is read separately. Result counts can move while agents work. Oversized records can be skipped. Filename categories are heuristic, including legacy comma-separated filenames. Category counts overlap. Review the source diff locally before drawing conclusions. A missing history store does not mean no changes happened. Pausing Predict does not remove old records or stop checkpoints.

### Offline attribution challenge

Can a matcher recognize a paraphrase when the right answer moves? Will it abstain if the answer disappears? Run the [synthetic challenge](../scripts/attention/verify_attention.py) from this checkout on macOS with Python 3.11+, Apple command line tools and the built-in English sentence embedding (revision 1).

```sh
python3 -ISB scripts/attention/verify_attention.py
```

The script compiles a temporary helper and runs it with networking disabled. All questions are fixed examples. It reads no conversations or project history, writes no scores and changes no hints. If the embedding is unavailable the check stops. This experiment runs separately from the CLI and the Compact action model.

- **References** have an explicit artifact identifier as an answer key. The matcher sees the follow-up with that identifier removed. Check reference_errors, group_errors and ambiguous_links. A group selection cannot prove a single line was preferred.
- **Paraphrases** include a related alternative and an unrelated one. Compare raw_first with correct, wrong and abstained over cases. A high abstention count can hide missed opportunities.
- **Negative controls** move the target, remove it and repeat it. Inspect order_changes, false_links_without_target and tie_links. Review any false link even when the script completes successfully.

These examples test specific failure modes. They cannot establish a user's intent, predict real-world precision or enable a recommendation. Keep thresholds fixed during evaluation and use fresh examples after changes.

## Check coverage

If a client ran tests but Umbra shows no checks, run `umbra predict --summary`
in that project. The optional `check_coverage` section in JSON distinguishes
two kinds of evidence over the retained week.

- **Runner reports** come from executed Umbra checks. Linked means Umbra
  recorded the report for a session, even if the result was inconclusive.
  Unassigned means it could not safely attach it. A reused result does not
  count as another execution. Use the correct client on an already approved
  suite, for example `umbra check node --host codex` or
  `umbra check node --host antigravity`. Without a client the default is human.
- **Shell exits** count observed hooks for recognized test commands in
  managed Codex and Antigravity projects. Zero and nonzero refer to the
  process exit code. Missing or conflicting codes are unknown. Even a zero
  exit cannot prove that tests ran or covered an edit. Compound commands
  and cancelled calls can be absent. These counts never grant test trust.

On eligible unexposed tool observations, managed projects also record
a keyed, project-specific fingerprint of the committed base in local
Predict history. It records neither the commit ID nor uncommitted changes.
It supports offline comparisons only. It cannot authorize source sharing,
replace a test result or establish what a user meant.

## Repeated work

In `predict --stats`, look for `work_shadow` under a client's turn usage.
It appears only for eligible turns with context permission, no delivered
assistance and at least one measured read or search before the first edit.

- A repeat is a successful, sized, non-partial read of the same file at
  the same byte count within two minutes, directly or after searches.
  Consecutive searches may use different queries.
- At the first successful search after a qualifying read, Umbra forecasts
  whether the next read will revisit that file. A partial read or failure
  breaks the chain.
- `repeat_turn_uncached` covers the entire measured turn. Neither equal
  lengths nor repeated work prove that a call could safely be skipped.

This comparison uses the existing short-lived read cache. It never returns
cached source, suppresses a tool or changes a hint.

## Direct caller discovery

In a managed repository with source context enabled, a question such as
“Who calls settleInvoice?” starts an optional local comparison for Codex
and Antigravity. It runs in shadow. The comparison never supplies a source
snippet, changes a hint or executes project code.

Git finds exact identifiers in the index. If several files match, Umbra
checks the matched buffers against the index and HEAD before using the
installed ast-grep Tree-sitter parsers. It looks for bare calls such as
`settleInvoice(x)`. It cannot resolve aliases, dynamic dispatch, method
calls or which definition a name refers to. Use language tooling for that.

The comparison covers up to 256 eligible Go, Python, Rust and TypeScript
files. It needs two to four matching files within a combined 16 KiB packet
and a 90 ms parser budget. A missing parser, oversized match, modified
candidate or failed check means no comparison. This is a bounded sample.

In `umbra predict --stats --json`, the collection field `caller_shadow`
counts comparisons, text matches and direct-call files. Under `turn_usage`,
`caller_read` and `other_read` count unexposed turns with successful reads
from each group before editing. One turn can count in both. A definition
or comment can be useful too. Fewer matches alone do not establish savings.

## Local neural discovery

Eligible Codex and Antigravity source requests also run a frozen 216-byte
network on the bounded Go, Rust or TypeScript discovery snapshot. It uses
file names, declarations, early text, body words and prefixes. Offline-only
features are zeroed. No model server, new index or network access is needed.
The two highest candidates must pass source verification. Boundary ties
abstain. These picks never supply a hint or source packet.

In `umbra predict --stats --json`, look for `neural_shadow` under each
client in `collection` for offers and file counts. Under `turn_usage` each
client and route counts observable turns and turns with a matching successful
read before editing. Only unexposed turns with observed reads qualify.
Overlap measures relevance, not saved calls or tokens.

## Symbol discovery

The 1.1 experiment starts with one known name. During the ordinary tracked-file scan, the lab build collects definition locations and looks for simple direct calls inside that function. It reads no additional files, starts no service and stores no index. Calls are lexical candidates. A shared name cannot prove the identity of a runtime target.

Only an isolated test invocation with both `UMBRA_LAB=1` and `UMBRA_PREDICT=test` can receive `shadow_evidence` in a single-name `umbra symbol NAME --json` result. The normal CLI, hooks, ranked search and multi-name requests do not emit them. Do not set these variables in your shell profile. No setup step is required for ordinary use.

The trial handles simple Python, Go, JavaScript and Rust functions. It caps the scan at 2 MiB for discovery, 4,096 definitions, a 4 KiB body and seven distinct candidates. Regular lookup retains its own limits. Partial scans, ambiguous definitions and unsupported bodies can produce no offer. When some Python names have no visible definition, only same-file candidates may survive. Nested scopes, decorators, aliases, computed calls, language-specific strings and generated code remain sources of uncertainty.

Measure savings by running the same task twice from a clean state. Count the first lookup, source inspection, ambiguity checks, follow-up batches, and the full request and reply size. Compare final locations with an independent answer key. Report protected files separately and never reopen them to fill a gap. These measurements do not establish that a human or an agent will use a proposed file.

The version 1 evidence packet has a receipt and a list of single-line declaration locations. The receipt binds the query, path filter, checkout, branch, commit, scanned working file contents and locations. An unborn branch, an unavailable repository identity or a revision change during discovery suppresses the packet. Recompute before reuse and discard on mismatch. This is a freshness check for a bounded scan, not an atomic filesystem snapshot or permission to read, write or run anything.

### Comparing later sessions

In a sufficiently populated recovery replay, `personalized_rank` compares the last check receipt with a prepared location when they disagree. Each development session gets one majority vote. At least 12 timely outcomes across three sessions and 75% agreement are required. The choice freezes before scoring later sessions. Unknown outcomes count toward offers but never as hits. Gains and losses use receipt-only lookup as the reference. This measures agent behavior and never writes a user preference or sends a hint.

### Automatic context evaluation

In managed checkouts, direct requests from Codex, Antigravity and Hermes can exercise three paths silently. Use ordinary language, for example “Where is client.send defined?” or “Change client.send to retry once.” Hermes still needs an approved checkout. No extra command or model is required.

Read each host’s `challengers.intelligence.collection.context_v1` in `umbra predict --replay --json`.

| Counter | Meaning |
| --- | --- |
| `source_fact` | A simple top-level Python declaration gives a line number, positional-only or keyword-only count, or a literal integer default. |
| `prepared` | A focused excerpt of up to 1,536 bytes could help. The agent still needs to verify behavior. |
| `ordinary` | No usable evidence was selected. This includes unclear requests and unavailable files. |
| `delivered` | Always zero in this shadow evaluation. Prepared evidence does not establish tool or token savings. |

Only new, assigned direct requests count. Paused, excluded and linked observations do not contribute. A short request must identify one Python symbol with a dotted name or a function and relative file. The reader checks a single tracked working-tree file up to 16 KiB, refuses links and never executes project code. This evaluation adds only a route code to the existing episode. The fact and excerpt stay in memory for that evaluation and never enter agent output.

## Turn accounting and adaptive routing

The router uses existing hooks and a small local classifier. It requires no background service.
An explicit project header such as `Repo: sample` followed by one short request
can identify a checkout from outside Git. The full request must still pass scope checks.
Names never authorize source delivery. A delayed tool link cannot become a direct request.

Run `umbra predict --summary` in the checkout. In `--stats --json`, `turn_usage`
groups closed managed Codex and Antigravity requests by client and route. Ordinary,
source and hint groups describe exposure. The shadow groups describe what would
have been prepared. These populations differ and cannot establish savings.
Only accepted operations are counted. Failures, unsupported tools and turns missing
a matching Stop can be absent. A revision change can also prevent a match.

A single-workspace Stop may carry explicit `turn_usage` with inclusive `input_tokens`,
`cached_input_tokens` and `output_tokens`. Antigravity can instead provide a
net `total_tokens` plus separate `cache_read_tokens`. Never forward session totals.
Clients may omit these fields. Missing receipts count toward closed turns only.
Token totals cover measured turns. Generic usage, text, paths and replies are not
read for costs. Hourly aggregates share the existing 168-hour retention and forget path.

### Graded context in shadow

For eligible managed Codex and Antigravity requests with source permission,
one bounded scan builds a candidate from Go, Rust or TypeScript. There is
no persistent graph, extra model or background index. The shadow route
sends no excerpts or test suggestions.

1. **Find the entry point.** Request words identify candidates. Resolve up to
   eight functions over two call edges. Reject ambiguous bindings, unknown
   inputs and unsupported calls. A lexical match alone is insufficient.
2. **Verify the files.** Compare the tracked working bytes, index and HEAD.
   The 16 KiB verification budget covers up to three production files and
   optionally one test. A test that breaks a tie must also pass verification.
   An unrelated dirty test cannot displace a valid production choice.
3. **Check recent reads.** Within the same session and revision, a successful
   read can count for up to 120 seconds. A later partial read invalidates it.
   When supplied, the byte count must match. This estimates reuse. It cannot
   prove that a model still has a file in context.
4. **Spend at most 1,536 bytes.** Explicit structural questions favor call
   edges. Otherwise keep whole bodies when they fit. Under pressure, reserve
   room for every signature and retain the entry body first, then helpers
   matching the request, then nearer helpers. Mark missing bodies explicitly.
   Abstain if even the entry and required outlines cannot fit.
5. **Look for a test.** A same-package Go test or directly imported Rust or
   TypeScript test can suggest an affected file. This is a heuristic. It
   cannot prove coverage, grant test trust, start a check or replace a suite.

In `umbra predict --stats --json`, `collection.<host>.adaptive_shadow`
counts bodies, outlines, graded packets and reuse candidates. `test_leads`
counts overlapping proposals with a test lead. Only the presence of a lead
is recorded, never its name. Projected bytes compare the same missing
functions with and without compression. Count actual costs separately.

### Paired repair pilot

Six synthetic three-file integer repairs per client, two each in Go, Rust
and TypeScript. Each pair used the same question and files in separate
checkouts. Order alternated. The test harness appended the native selector's
excerpts to the treatment prompt. The ordinary arm used client tools alone.
Three packets contained full definitions and three omitted an oversized helper.
The harness verified the expected edit across inputs 0–200 locally and required
the old and new integers and a corrected sample output. All 24 replies matched.

| Client | Tool attempts | Total tokens | Uncached tokens |
| --- | ---: | ---: | ---: |
| Codex | 12 → 3 | 224,837 → 112,811 | 24,400 → 20,697 |
| Antigravity | 33 → 25 | 268,608 → 252,246 | 130,297 → 130,108 |

Totals include output. Uncached totals exclude reported cache reads.
Antigravity completed 18 file reads in each arm. Failed reads fell from
15 to 7. Four of six Antigravity pairs and two Codex pairs used more
uncached tokens. Codex saved 3,111 uncached tokens on the three complete
packets and 592 on the three mixed ones. These are single runs on small
tasks, with variable cache state. They measure prompt supplementation,
not live hook delivery or a win over the previous selector. Test targeting
and cross-turn reuse need independent validation. Neither client qualifies
for automatic delivery from this pilot.

### How to read the 5.0 shadow comparison

A proposal keeps up to three project-keyed file identifiers, sizes and match flags
in the current stream. No new source or prompt text is saved. A successful attributed
read can match any proposed file once. Reads after the first edit do not add credit.
The comparison excludes exposed turns and abandoned probes. Without an observed
successful file read the outcome is unknown. A read outside the packet shows no
overlap and cannot establish that a packet was irrelevant.

At Stop, the probe is discarded. Revoking the grant clears open probes and recent
read keys. Aggregate counters expire within the existing seven-day window and can
age out sooner under the global row cap. Use `umbra predict --forget` only if you
intend to remove prediction history.

* `matched_turns / observable_turns` counts turns with at least one match.
* `matched_files / proposed_files` measures overlap across those observable turns.
* `matched_file_bytes` counts whole file sizes, even when the client read just a
  portion. `packet_bytes` counts excerpts. Neither measures billed tokens.
* `confirmed_bytes` sums the largest explicit successful byte count per matched
  file in each turn. It never adds overlapping ranges together. If any matched
  file lacks a valid count, `unknown_volume_turns` increases and that turn
  casts no vote. A read outside the proposed set earns zero credit.
* `shadow` compares this conservative estimate with twice the packet size plus
  a 192-byte allowance per copy. Older whole-file votes are excluded. Neither
  the estimate nor a missing token receipt proves savings. Check
  `missing_receipts` and `first_retained_hour` before comparing totals.
* `trial_candidates / trial_observed` measures experimental eligibility among
  observable probes. It includes prepared packets and cold starts in the
  highest band. This choice is frozen before the reads and grants no access.
  Compare ordinary operation, the selected packet (including abstentions)
  and independently supplied evidence on the same tasks. Report incomplete
  comparisons separately and check quality before claiming any savings.

For each project, client and packet type, group verified input size relative to
that cost at 1×, 2× and 4×. Below cost the decision is always `hold`. Each band
gets at most one vote per completed hour. Positive hours require more than twice
as many above-cost examples as below-cost ones. A threshold classifier fits those
votes, penalizing misses twice. Fewer than 16 hours in the current band means
`cold`. A `prepare` decision also requires strong support within that band.
Hours may belong to the same task. This is a filter, not independent validation.

### Paired packet check

Six synthetic tasks per client covered Go, Rust and TypeScript, with three call
graphs and three integer repairs. Order alternated. We supplied matching evidence
directly in the treatment prompt and scored exact JSON responses. No real project
files were sent. The trial measures packet utility conditional on correct selection.
It does not evaluate automatic activation, code execution or general repair quality.

| Client | Correct, control → packet | Calls | Input plus output, including cache | Excluding cached input |
|---|---:|---:|---:|---:|
| Codex | 6 → 6 | 14 → 5 | 219,903 → 120,486 | 20,167 → 17,704 |
| Antigravity | 6 → 6 | 25 → 22 | 329,787 → 211,916 | 140,518 → 124,767 |

### How to decide whether to deliver

Keep the new route in shadow. For each client, freeze a task set before fitting.
Run fresh sessions in alternating order on identical clean checkouts. Compare
the same client with no attachment, with the automatic selector, and with
independently verified evidence. The third arm estimates how much headroom
better selection offers. Include refusals, failures and abstentions.

Require independent paired repairs with executable checks, no lost solutions,
at least 30% fewer calls and 20% fewer uncached tokens per client before
considering live delivery. Count all paid input and output across retries and
record cache reads separately. Report receipt coverage and missing pairs.
Compare the sums over matched tasks. Group uncertainty by project, since
repeated turns from one project are correlated. A permission regression,
unverified attachment or selection from stale code blocks promotion regardless
of savings. Passing these checks does not change any grant.

## Source context

Source context starts off. Upgrading preserves prior grants and never creates a new one. From a trusted
managed project, run `umbra predict --context-on`. Leaving managed mode revokes source access across that project’s worktrees. Switching back requires fresh consent. Check `umbra status`.
Ask your connected agent something like “Compare src/fees.ts and src/tax.ts”.
Use paths relative to the repository root. No special chat command is needed.

**Upgrading to 4.0.0.** Automatic delivery now accepts a direct operation followed by the paths, such as
`Please review a.rs and b.rs`. Mentions, questions about a previous review, extra instructions and ambiguous
scope generally fall back to ordinary agent handling. A simple output constraint such as “No edits.”
is supported. If the request needs more detail, let your agent inspect the files normally.
This filter only controls what Umbra attaches. It cannot restrict your client's own tools.

**Your agent and its provider can receive the complete files.** Only opt in
where sharing source is allowed. The grant covers Codex, Antigravity and
Hermes across worktrees of this project in this Umbra home. Hermes still
requires its existing repository allowlist. A short direct request must
name two or three tracked Go, Rust or TypeScript files of the same language.
The combined source and path labels must fit 1,536 bytes. File contents must
be ASCII and match both the Git index and the commit. Umbra skips links, uncommitted content and
recognized sensitive data. Filters can miss secrets. The client may retain
context or read more files if a dependency is missing.

Run `umbra predict --context-off` in the project to revoke access.
`--forget` removes that project's grant. `--off` and `--shadow` revoke all
source grants in this data home. `--auto` alone never enables source sharing.
Already delivered messages remain subject to the client's retention policy.

## Context benchmark

We compared the same request with and without a small source packet in
24 synthetic tasks, eight each in Go, Rust and TypeScript. Each client
ran both orders across the panel. The experimental hook carried a receipt
to verify delivery. The release adds a committed-content check and omits
the receipt. These are pilot results, not production cost estimates.

| Client | Tool attempts | Total tokens | Tokens excluding cache reads | Exact responses |
| --- | ---: | ---: | ---: | ---: |
| Codex | 72 → 0 | 1,365,103 → 345,102 | 120,256 → 105,870 | 24 → 24 |
| Antigravity | 48 → 4 | 808,078 → 462,166 | 472,694 → 432,170 | 24 → 24 |
| Hermes | 48 → 21 | 173,828 → 138,979 | 29,892 → 36,259 | 16 → 23 |

Codex controls included 34 failed commands. Hermes reread files on ten
tasks and used 21% more uncached tokens. One previously exact answer
added unwanted text. Every first array had the expected values.
In six additional pairs per client, oversized inputs stayed silent in
both arms. We give no credit for differences between those arms.
Only three of 58 sampled upstream file pairs fit the budget. Those
projects were checked offline for coverage, without model calls.

Run `python3 -IB scripts/bench.py --cli /absolute/path/to/umbra-native`
from the checkout to measure local hook latency. This independent
microbenchmark runs two warmups and 12 measurements per condition in
a disposable repository. It never contacts an agent or estimates tokens.

### Measuring local overhead

For a bounded test on a larger checkout, run
`python3 -IB scripts/bench.py --files 1000 --cli /path/to/umbra`.
Use the same file count and machine for both binaries. Compare the enabled
and disabled median and p95 separately. An exact request such as
“Compare fee.ts and total.ts” skips speculative search across unrelated files.
Asking about their callers still allows a broader lookup. One Git batch
checks the committed bytes for the whole set.

#### Local candidate comparison

We compared v2.0.0 with candidate `c70c646` on one Apple Silicon Mac.
Both optimized binaries used isolated stores, the same managed synthetic
checkout with 1,000 tracked TypeScript files, and source context enabled.
After four warmups, we alternated which binary ran first for each of
100 pairs per operation. Times include process startup and hook handling.

| Codex hook | v2 median / p95 | Candidate median / p95 |
| --- | ---: | ---: |
| Compare two named files | 87.74 / 96.87 ms | 51.42 / 57.92 ms |
| Record an ordinary read | 14.79 / 16.57 ms | 15.43 / 16.65 ms |

The named request ran faster in 100 of 100 pairs. Ordinary reads ran faster
in 36 of 100. The separate `--files` benchmark above runs one binary at a
time, so compare paired runs under similar machine load. Both builds kept
all 20 observations in the concurrent report check. The binary grew by
16,800 bytes. No model ran in these measurements.

### Comparing delivery strategies

Umbra records a second decision in each host’s
`challengers.intelligence.collection.context_v2` replay report. Each eligible
request contributes to one category. The original `context_v1` counters
continue to describe the available evidence.

| Category | Proposed handling |
| --- | --- |
| `direct` | Resolve a supported declaration fact locally when the question explicitly requests a JSON integer. |
| `complete` | Prepare the caller and all statically recognized helpers for a simple Python calculation. |
| `partial` | For Codex only, consider the small caller with its import intact when a helper cannot be included. |
| `listed` | Consider two or three explicitly named, tracked Go, Rust or TypeScript files in one language. This does not imply dependency coverage. |
| `focused` | For “Review readItem in cache.go”, count a unique, bounded function excerpt in a tracked file up to 64 KiB. This lexical estimate stays local even with delivery enabled. A matching excerpt cannot establish dependency coverage. |
| `with_constants` | The function, binding and up to three directly referenced integer constants fit together. This is a shadow estimate only. |
| `with_helper` | The caller and one arithmetic helper fit alongside any directly referenced constants. Shadow only. |
| `with_chain` | The helper calls one more arithmetic function in the same dependency file. Both definitions fit. Shadow only. |
| `local_outline` | At least one helper only fits as a signature. Umbra marks the missing body and stops following that branch. This is a navigation lead only. Shadow only. |
| `local_trace` | Up to three additional functions in the caller’s file fit. These are navigation leads and may omit dependencies. Shadow only. |
| `location` | For a question like “Where is readItem defined in cache.go?”, look for one top-level Go, Rust or TypeScript function header in a tracked file up to 64 KiB. This lexical hint cannot establish what the function does. |
| `ordinary` | Leave the task with the client. This includes unsupported requests and incomplete graphs on Hermes and Antigravity. |

Listed files share a 1,536-byte budget including path labels. Paths must be
separate words in a single-line ASCII request shorter than 240 bytes. One
index check covers the set. Missing files, links and oversized packets
fall back to ordinary handling.

A focused request can include a follow-up question, for example
“Inspect price in billing.ts. What does price(8) return?” Umbra measures
the original function lines, including the signature, against the same byte
budget. With source context enabled it checks the entire enclosing file
against the index and commit. A change outside the function can invalidate
the selection. A second named source rules out this single-function path.
Only the category is recorded. The normal hook never sends this excerpt.

For eligible requests with source context enabled, Umbra can inspect one
additional tracked file up to 4 KiB. For example, if `web/cart.ts` imports
`./math/rates.ts`, the search starts under `web/`. Umbra never searches
the repository for a matching filename. It recognizes TypeScript namespace
imports, Rust sibling wildcard imports and two-file Go packages.

The caller must have a single binding and a final function with one integer
or number parameter. Umbra recognizes up to three direct references,
including at most one call passing that parameter unchanged. A helper
must return one arithmetic expression using its parameter and integer
literals. It can span lines. It may pass that parameter unchanged
to one more helper in the same file. That last helper cannot call another
function. A missing leaf, a cycle or a captured value rules out the chain.

When a typed equation is shorter, Umbra retains the name, parameter,
numeric type and original expression. For example, the Go helper
`func cost(q int) int { return (q + 4) / 5 }` becomes
`cost(q: int) = (q + 4) / 5`. The expression keeps Go integer division.
Umbra never substitutes values or simplifies the arithmetic. The caller,
binding and constant declarations stay intact. This applies only to the
restricted arithmetic grammar above. Same-file navigation stays separate.

Both files must match the index and commit. The combined excerpt must fit
the same 1,536 bytes. Missing, ambiguous or changed dependencies leave
the caller in `focused` if the caller is still valid. These checks estimate
available evidence without running code or proving module resolution.
If the sibling check yields nothing, Umbra can follow unqualified calls
inside the verified caller file. It checks up to 12 distinct names within
two hops. It skips qualified methods and masks ordinary strings and comments.
This lexical scan cannot resolve every local binding or dynamic call.
Only the category survives. None of these paths sends an excerpt.

Python dependency tracing covers a narrow subset. Each module has one unary
function with a single arithmetic return and at most one explicit local
import. The reader follows at most two import edges, rejects cycles and
limits the combined source packet to 1,536 bytes. Complete means that the
recognized references were found. It does not establish runtime behavior.
The client split is an experiment based on a small pilot.

The context report stores categories and a delivery flag. The v2
`delivered` count records offers generated for a hook, not proof of
consumption. Only `listed` is eligible for opt-in delivery. Offered
turns are excluded from blind learning. Preview counts cannot establish savings.

For actual offers, check `collection → <host> → source_context` in
`umbra predict --stats --json`. This includes hosts with no blind examples.
The report counts the first observed inspection, search, edit or check
within five minutes in the same session and revision. A new request,
reset or missing attribution breaks the comparison. `unobserved` includes
offers with no qualifying follow-up. An inspection may concern another
file. Neither silence nor a later action proves a tool call was saved.

## Helper selection

With managed source context enabled, Umbra can evaluate a function named
in a request and up to three local helpers within two calls. It checks
the tracked source against the current revision. An optional [ast-grep
fallback](guide.md) can recover missed declarations. Candidate excerpts
stay in shadow even when whole-file delivery is enabled. No new setup,
index service or language server is required.

In a local replay of 108 tasks across 40 cached Go projects, the fallback
increased full helper matches from 57 to 89 out of 141. Complete sets rose
from 34 to 42 out of 68. All 40 negative controls stayed empty. The labels
come from Go syntax and same-file bindings. They cannot establish runtime
dispatch. On one Apple Silicon Mac the extra parse took about 7 ms median
and 17 ms at p95 when needed. These timings exclude Git and hook overhead.

A separate pilot compared a caller alone with the caller and a verified
helper on six synthetic two-number repairs in Go, Rust and TypeScript.
Each proposed numeric repair was checked on 201 inputs. Only pairs with
two correct repairs and two matching delivery receipts earn savings.

| Client | Matched pairs | Tool attempts | Total tokens | Uncached tokens |
| --- | ---: | ---: | ---: | ---: |
| Codex | 6 of 6 | 16 → 0 | 413,481 → 86,362 | 90,437 → 29,530 |
| Antigravity | 3 of 6 | 3 → 0 | 110,124 → 57,754 | 62,074 → 57,754 |
| Hermes | 0 of 6 | — | — | — |

Five Antigravity turns lacked delivery confirmation. Hermes returned no
passing numeric repairs in the first run. A repeat with clearer instructions
and reversed order lost one previously correct solution and increased
uncached usage. These tasks measure the value of a correct helper, not
the additional savings attributable to the parser. The results do not
qualify automatic helper delivery.

### Committed state and contention

Project mode, Predict history and checkpoints follow the main checkout
across linked worktrees. Lessons are checkout-specific. Moving a repository
can change its identity. Inspect grants before reconnecting. Check
`umbra status --json` before forgetting a project. Forgetting covers its
linked worktrees and resets the machine-wide unbound intake counters.

Mode and setup share one policy operation. Source revocation can commit
before a live mode change fails. On failure, mode exits nonzero and
reports `committed` from independent reads of both stores. A null field
means unknown. Check status, release the conflicting writer and retry the
intended operation. Re-enable source sharing only by explicit choice.

Passive reports can read committed data while a writer holds a reservation.
An exclusive or pending commit can still make a report unavailable.
Delivery counts cover committed observations. A live session can exist
even if Predict could not record it. For temporary local diagnosis, set
`UMBRA_OBSERVATION_RECEIPTS=1` in the invoking process. Count committed
receipts and unavailable warnings separately on stderr. Neither includes
prompt text, paths or identities. Umbra keeps no second failure log.

Schema 1 creates project tables for streams, episodes and patterns.
Delivery, predictor, research and context grants can appear lazily.
Meta, assistance, intake and the link boundary are global. The version 1
numeric checkpoint uses bias 0, current operation 1–5, previous operation
6–11, run length 12–15, client 16–20, task 21–27 and outcome 28–30.
Changing their meanings requires a checkpoint version change.

## Offline retrieval reference

[Replay code](../test/reference/retrieval.py) and [synthetic examples](../test/test_retrieval.py)
let contributors evaluate a candidate policy without enabling it in the CLI.
Run `python3 -ISB test/test_retrieval.py` from the source checkout.
The reference uses the Python standard library and includes no encoder weights,
agent logs or background job.

- **Discovery** takes a ranked list and caller-supplied unit vectors. A unique
  semantic leader can fill an empty slot or replace the weaker of positions
  seven and eight if its cosine advantage exceeds 0.1. Compare files found
  and displaced at the same eight-file limit.
- **Recovery** treats a failed check followed by a tracked single-file edit
  and a matching pass as a possible repair. Supply an ordered, request-scoped
  window with timestamps in seconds. Exclude ambiguous bindings and unverified
  receipts before calling the reference. A pass does not establish causality.
- **Replay** groups ordered task terms into temporary fingerprints. Replay
  one project revision at a time, using distinct session keys. Require agreement
  from at least two earlier independent sessions for the same fingerprint and
  check profile. Tied timestamps cannot teach the current prediction.
  Earlier observations can seed a later evaluation window without recounting
  them. Inspect offers, verified cases, gains and losses together.

Fingerprints are matching keys, not anonymized text. Keep them in memory.
No result automatically changes delivery, permissions or model weights.
