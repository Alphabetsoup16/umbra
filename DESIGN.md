# Designing Umbra

**Give your agent intuition.** Show what the agent could anticipate, how Umbra checks the forecast and when the agent can receive a hint.

## Name the behavior first

Use **Umbra** for the product and **Predict** for the feature. Use the command spelling `umbra predict` in examples. Name the decision in headings. Reserve paper titles, algorithm names and experiment identifiers for the technical reference or an attribution.

- A **request** is what someone asked for. An **action** is what a client did. A verified **outcome** describes a specific result. A **preference** needs evidence of a choice.
- A **forecast** is a guess recorded before the next observation. A **hint** is a suggestion delivered to a client. Shadow mode keeps forecasts local. Automatic mode allows qualified hints in managed projects.
- **Replay** compares approaches on existing observations. A **trial** tests a fixed approach on later work. Always identify the baseline, coverage and unit of comparison.

Give a new approach an existing comparison to beat and a reason to remove it. Reuse the event, storage and reporting paths. Add a user-facing control only when the user has a distinct decision to make.

![Umbra. Give your agent intuition.](docs/umbra.svg)

## Start with the next decision

Show a decision in a half-finished task before introducing the machinery. A reader should be able to answer three questions in order.

1. **What might happen next?** Lead with a real file, turn, decision or test result.
2. **What do we know?** Distinguish a prompt from a diff, an observed result from an executed check, and a forecast from an outcome.
3. **What can I do safely?** Offer the smallest useful next step. Show a preview before an irreversible command. Name the required approval and the scope it covers.

A single person should recognize the value before a second agent appears. A different model or editor should still be able to follow the example.

## Use the mark at small sizes

![Umbra icon](docs/mark.svg)

Use the [standalone vector](docs/mark.svg) for the repository avatar, app icon and compact placements. The mint U traces the observed path. The open arc and apricot dot suggest one possible next step. Preserve the dark tile and the three separate shapes. Test at 24 and 48 pixels. Keep the tagline “Give your agent intuition.” in surrounding text when space allows. Leave it out of the icon.

## Use the eclipse once

The eclipse belongs on the [README](README.md) cover. Its rim brings an obscured edge into view. Use the orbit lines to suggest continuity across turns. Keep the wordmark and promise on the left, the illustration on the right. Preserve the 1200 × 350 canvas and the 68-unit text inset. Keep the sky quiet behind the type.

Inside a guide, spend the space on evidence. Prefer a table for exact comparisons, a short command for an action and a diagram when sequence, timing or branching matters. Skip decorative panels, badge walls and repeated cover art.

## Give color a job

| Role | Reference | Use |
| --- | --- | --- |
| Night | `#10192b` | Opaque diagram background in both themes |
| Paper | `#edf3fd` | Primary labels on night |
| Slate | `#a2b5cc` | Section labels and supporting text |
| Mint | `#74ebd3` | Primary path or executed operation |
| Periwinkle | `#99b7f5` | Secondary path or observer |
| Apricot | `#ffc397` | Question, uncertainty or decision point |

Reserve gradients and glow for the cover. Lighter text tints and darker fills may support the core colors. A line’s color identifies its role, never its success. Use words and shape or line style so the graphic still works in grayscale.

![Two callers share one approved run. A executes, B observes and a later request runs again.](docs/workflow.svg)

In this example the eye follows the solid paths from left to right. The dotted segment shows waiting. The last sentence explains exactly when sharing ends. That boundary is as important as the happy path.

## Make the small version work

- Use native Markdown for prose and tables. For SVG labels use Helvetica Neue, Arial and the system sans-serif fallback. At 1000 units wide, use 22 for labels and 16 for short uppercase headings. Leave 40 units at each edge.
- Give every diagram one question and one reading direction. Label outcomes directly. Supply a title, description and meaningful Markdown alt text. Repeat the essential result in prose for small screens.
- Use a self-contained SVG with a viewBox. Keep it editable and below 32 KiB. Use local references only. Avoid embedded raster images, scripts, external fonts and animation.
- Inspect the rendered README at 390 and 950 pixels, in light and dark themes. Check clipping, contrast, label order and whether a reader can follow the example without zooming. Keep the first command block short enough for a phone.

## Keep the story true

Change documentation with the behavior it describes. The README owns the promise and first example. The [operator guide](docs/guide.md) owns setup, scope, recovery and approvals. [Predict](docs/predict.md) describes current behavior. Its [roadmap](docs/predict-roadmap.md) owns hypotheses. CLI help owns argument syntax. Link to the owner instead of repeating long instructions.

Check examples against a disposable checkout when behavior changes. Use synthetic names and relative paths. Keep personal transcripts, screenshots of live projects and volatile performance numbers out of the guide. State what is unmeasured. A simulation cannot establish saved time or prevented failures.

`npm test` checks mechanical consistency first. Run `python3 -IB docs/check.py` for a quick review of documentation alone. A reviewer still needs to compare changed examples, promises and diagrams with actual behavior.
