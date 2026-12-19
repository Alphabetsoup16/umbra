# What should an agent anticipate?

[Try Umbra](README.md#try-it) · [Give feedback](https://github.com/Alphabetsoup16/umbra/issues/new?template=feedback.yml) · [How we evaluate forecasts](docs/predict-roadmap.md)

A check fails. You usually read the caller before editing. Should the agent find that caller for you? A correct guess is only the first piece of evidence.

## Now · Learn before suggesting

Umbra observes selected events from connected clients, records a forecast and scores it against what happens next. In managed projects, Predict can share a qualified [hint](docs/predict.md#automatic-hints) about the first step. A hint cannot change a file, start a test or grant permission.

The immediate priorities are reliable setup, correct attribution across turns and honest handling of missing data. We want to know where a first session breaks and which features bring you back.

## Next · Test what personalization adds

Compare predictions informed by earlier work against simple rules and a task-only alternative on the same later sessions. Measure how often Umbra stays silent, how early it is right and what it costs. Keep three questions separate.

| Question | Evidence |
| --- | --- |
| What happened? | A later operation in the same eligible session |
| Did it work? | A verified result on the right revision |
| Did you want it? | A clear request or correction, with its scope preserved |

An agent repeating an action cannot establish a human preference. Sparse or conflicting evidence should keep Umbra quiet.

## Later · One small experiment

If a project and client repeatedly meet the [review criteria](docs/predict.md#read-a-report), the first proposed trial is a single relevant source location after a failed check. Participation would be voluntary. Compare time to useful evidence, incorrect suggestions and interruptions against silence. Stop if the trial leaks data, distracts users or fails to help.

Richer interventions still require independent review. A useful workflow should survive a model upgrade. If a newer client handles a task well on its own, simplify the integration.

## Help shape the next decision

Try one ordinary task. Tell us about one moment you wanted help and one where you wanted the agent to wait. [First-week feedback](docs/alpha.md) is optional. Use synthetic examples and keep private work on your machine.
