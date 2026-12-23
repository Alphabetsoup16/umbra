# Your first week with Umbra

[Overview](../README.md) · [Privacy](privacy.md) · [Roadmap](../ROADMAP.md)

Participation is voluntary. You can try the [offline demo](demo.md) without connecting a client. Nothing is automatically sent to maintainers.

## What we want to learn

Does the same predictor do better with a person’s permitted local history than with task and project context alone? The current report only compares against simple baselines. It cannot answer the personalization question yet.

## Your first session

1. Use a trusted macOS account and a non-sensitive Git project with a commit. Read the [data boundaries](privacy.md) before deciding whether to install account-wide hooks. If any project is unsuitable, use a separate account or skip hooks.
2. Follow [setup](../README.md#try-it). Start inside the checkout. Work normally. Keep labs, generated scenarios and scripted replays away from the real store.
3. Run `umbra status` and check `umbra predict --summary` for the expected host. If absent, review host permissions and start a new thread. A linked operation may carry context from outside Git but cannot establish who wrote it.
4. Use the short report after seven days and again seven days later. Keep it private unless you deliberately share it. You may stop at any time. [Pause, forget or disconnect](privacy.md#how-to-leave).

## Your local report

In the Git project you used, run `umbra predict --summary`. The command prints a rolling seven-day summary and sends nothing. Add `--json` for the same information in a structured format. The weekly review counts eligible requests and tool events separately. Source offers include exposed requests outside the blind sample and cannot prove use or savings. The JSON field `mode` still identifies the shadow evaluation. Check `umbra status` for live hint readiness. A single session can confirm delivery before there is enough evidence to score a forecast.

For adaptive routing, read the [measurement guide](predict.md#turn-accounting-and-adaptive-routing).
If you see tool events but no direct requests, open the project folder in the client
and try a new thread. If tokens are unknown, the client did not supply usable
per-turn usage. File overlap measures relevance only. Keep live delivery off for
discovered dependencies while gathering evidence.

The first line of counts separates reused test results from denied edit reservations. These are retained counters for the current UTC hour and the preceding 167 hours. Reuse counts a completed result received by a follower. A denial counts a hook or event reservation refused by the writer guard. Retries can count again. Neither proves time saved or a conflict prevented. Older versions did not count denials.

Per client, verified checks count only eligible runner outcomes. Issued forecasts can exceed graded ones when there is no matching opportunity within 30 seconds. A recurring change is the most frequent switch between known operations within 30 seconds, seen at least three times across two or more sessions. The learning note identifies the first unmet evidence requirement.

The summary shows the CLI version, eligible and excluded counts, and per-client collection status, events, contributing sessions, graded next actions, hits, accuracy, strongest simple baseline and coverage. Zero graded forecasts means accuracy is unknown. Zero hits on graded forecasts means none matched. An unavailable summary can mean collection is paused or this checkout is excluded. Check installation separately with `umbra doctor --setup`.

It omits paths, project names, session identifiers, prompts, preferences, commands and exact times. Small counts can still reveal work patterns. Read it privately and share only what you choose. [Tell us about one moment](https://github.com/Alphabetsoup16/umbra/issues/new?template=feedback.yml) in your own words. No report or logs are required.

## Pilot design for maintainers

- Recruit 5–10 volunteers for a feasibility pilot only after distribution review. Include single-agent developers. Give each a clean install and removal exercise. Count setup successes, time to first eligible event, missing host coverage and reasons for dropping out. Ask before collecting any feedback.
- Keep decisions silent. Check at days 7 and 14. Record window boundaries locally, avoid overlapping comparisons and extend collection to day 28 if sparse. Report the number of people, projects, sessions and graded opportunities separately. Never pool a prolific agent as evidence about multiple people.
- Separate direct requests, linked tools, subsequent actions, verified checks and corrections. Missing labels remain unknown. A correction can be a change of goal. Never use model guesses or silent acceptance as preference labels.
- Before evaluating personalization, freeze the task-only comparator, allowed history, equal decision budget and thresholds. Compare on the same later sessions. Include wrong, late and silent predictions, coverage, calibration, lead time and resource cost. Report regressions per person. No cross-person training. If author attribution is unavailable, describe the result as project-level.
- [Readiness](predict.md) remains a screening step. Require two disjoint qualifying windows for the same project, host and capability and human review before considering a separate trial. The first proposed assistance is one revision-checked range after a failure. Compare it to silence on time to independently useful evidence, interruptions and correctness.
- Stop for leakage, unexpected execution, stale evidence, host disruption or inability to forget. Disable hooks, preserve only locally needed diagnostics and follow [private reporting](../SECURITY.md). A pilot with too few labels is inconclusive.
