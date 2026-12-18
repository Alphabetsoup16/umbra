# Umbra private alpha

[Overview](../README.md) · [Privacy](privacy.md) · [Method](predict-roadmap.md)

**Status — preparation only.** No enrollment, public release or live suggestions. A [reviewed build](release.md) and owner permission are required before distribution. One person, one supported client and one Git project are enough.

## Before accepting an invitation

Complete the [private contact check](../SECURITY.md#report-privately) with the repository owner first. Keep that conversation available for security reports. If the check is incomplete, wait to accept a build or repository access.

## What we want to learn

Does the same predictor do better with a person’s permitted local history than with task and project context alone? The current report only compares against simple baselines. It cannot answer the personalization question yet.

## Your first session

1. Use a trusted macOS account and a non-sensitive Git project with a commit. Read the [data boundaries](privacy.md) before deciding whether to install account-wide hooks. If any project is unsuitable, use a separate account or skip hooks.
2. Follow [setup](../README.md#try-it). Start inside the checkout. Work normally. Keep labs, generated scenarios and scripted replays away from the real store.
3. Check `umbra predict --stats` for the expected host. If absent, review host permissions and start a new thread. A linked operation may carry context from outside Git but cannot establish who wrote it.
4. Use the short report after seven days and again seven days later. Keep it private unless you deliberately share it. You may stop at any time. [Pause, forget or disconnect](privacy.md#how-to-leave).

## Your local report

From the project being studied, run `umbra predict --readiness`. Check [how to interpret the results](predict.md#read-a-report) before sharing any findings.

For a shorter summary, the optional Node helper requires the development checkout and the native executable at `~/.local/lib/umbra/umbra-native`. Replace the example checkout path.

```sh
node ~/src/umbra/scripts/alpha.mjs
```

The script prints a rolling seven-day summary. It reads readiness once and uploads nothing. It includes recognized host names, event totals, graded next-action counts, contributing sessions, accuracy, strongest simple baseline and coverage. No prompts, repository names, identifiers, exact times, commands, individual preferences or file contents. Small counts can still reveal work patterns. Review the output before sharing. Missing observations and zero accuracy are different.

Optional feedback in your own words is enough. Which step was confusing? What did you expect the agent to anticipate? Would you keep it installed? Share no source, raw reports, logs or customer details.

## Pilot design for maintainers

- Recruit 5–10 volunteers for a feasibility pilot only after distribution review. Include single-agent developers. Give each a clean install and removal exercise. Count setup successes, time to first eligible event, missing host coverage and reasons for dropping out. Ask before collecting any feedback.
- Keep decisions silent. Check at days 7 and 14. Record window boundaries locally, avoid overlapping comparisons and extend collection to day 28 if sparse. Report the number of people, projects, sessions and graded opportunities separately. Never pool a prolific agent as evidence about multiple people.
- Separate direct requests, linked tools, subsequent actions, verified checks and corrections. Missing labels remain unknown. A correction can be a change of goal. Never use model guesses or silent acceptance as preference labels.
- Before evaluating personalization, freeze the task-only comparator, allowed history, equal decision budget and thresholds. Compare on the same later sessions. Include wrong, late and silent predictions, coverage, calibration, lead time and resource cost. Report regressions per person. No cross-person training. If author attribution is unavailable, describe the result as project-level.
- [Readiness](predict.md) remains a screening step. Require two disjoint qualifying windows for the same project, host and capability and human review before considering a separate trial. The first proposed assistance is one revision-checked range after a failure. Compare it to silence on time to independently useful evidence, interruptions and correctness.
- Stop for leakage, unexpected execution, stale evidence, host disruption or inability to forget. Disable hooks, preserve only locally needed diagnostics and follow [private reporting](../SECURITY.md). A pilot with too few labels is inconclusive.
