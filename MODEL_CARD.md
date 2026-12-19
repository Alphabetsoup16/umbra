# Umbra Compact

[Overview](README.md) · [Reading the scores](docs/predict.md#frozen-public-gru) · [Attribution](THIRD_PARTY_NOTICES.md#public-action-model)

Umbra Compact estimates the next observable coding action from recent activity. It runs during local prediction reports. It cannot run commands, grant permissions or change what an agent sees.

| Property | Compact build |
| --- | --- |
| Inputs | Current and preceding action, capped repetition and short recurrent state |
| Outputs | Probabilities for search, inspection, editing and a test attempt |
| Size | 24 recurrent units, 2,908 parameters, 11,632 bytes of float32 weights |
| Runtime | Native Rust on CPU, embedded weights, no model service or download |
| Adaptation | Local calibration during replay, discarded when the report ends |

## What the scores mean

In a held-out public evaluation of 23,030 transitions, Compact predicted 14,571 next actions correctly (63.3%). When the action changed, it picked the exact next action on 2,872 of 9,817 changes (29.3%). It predicted a change on 1,514 of 13,213 repeats (11.5%). These are highest-probability choices across six source groups. Repeated actions and large groups dominate the pooled result. A test attempt says nothing about whether the test passed.

These results describe mapped public traces. Tool naming, missing observations and differences between agents can change performance. Unrecognized calls split the evaluation sequences. Compare against repetition and linear predictions on the same work before interpreting accuracy as value.

## Provenance and privacy

The [embedded weights](src/predict/learning/engine/weights.rs) derive from [NVIDIA Open-SWE-Traces](https://huggingface.co/datasets/nvidia/Open-SWE-Traces/tree/ff9795fd83e47a856aacbbe8c3775ba5ec3100c8). The distribution contains inference code, weights and synthetic regression vectors. Training scripts, source trajectories and user history are excluded. Builds reproduce inference from the supplied weights. They do not reproduce training.

Run `umbra predict --stats --json` in a project with eligible history. Under `sequence_replay.by_host`, each host reports `public_gru.all` for the frozen model. In a compact build, compare `public_gru.compact.personalized_later` to `public_gru.compact.later.next`. Zero evaluated cases means there is no independent comparison yet.

## Comparing local adjustments

The `supported_later` comparison additionally requires three independent earlier sessions in the same context. Check `supported_adjustments` before attributing any change to personalization. The [shadow report guide](docs/predict.md#reading-the-shadow-comparisons) distinguishes predicted behavior, stated preferences and verified outcomes. The compact weights are unchanged.
