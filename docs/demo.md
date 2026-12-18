# One change, three agents

**[Download the interactive demo](demo.html)** and open the saved HTML file in your browser. On GitHub, select **Download raw file**. It runs offline with no installation, tracking or calls to a model.

### From the command line

With a current source build, `umbra demo` shows the match and `umbra demo --edit` shows the miss. Both grade a fixed illustrative forecast with the native next-action scorer. The coordination steps are an illustration of the test below. No Git repository, agent, subprocess or stored activity is involved.

To save the same interactive page in a new file, choose an unused filename, then run the following.

```sh
umbra demo --html > umbra-demo.html
open umbra-demo.html
```

### Choose the outcome

Choose **Play** for a 31-second walkthrough. Choose **Inspect** or **Edit** on the first screen to compare your action with the forecast. Use the arrow keys or select a chapter to pause and explore.

## Make the prediction miss

1. **Predict.** A check fails. Umbra forecasts an inspection and stays silent.
2. **Compare.** The agent reads the caller. Choose **Try an edit instead** to change the outcome. The earlier prediction stays fixed.

These opening scenes illustrate how scoring works. They contain no measured accuracy or personal data. The remaining scenes follow a reproducible coordination test with three simulated clients.

## Replay the coordination test

![Two clients share the same running job. A later request needs another run.](workflow.svg)

Run this from a trusted checkout with Node, Python and Git. It uses three client identities and the real coordination CLI. No model calls, personal history or account approval files are needed.

```sh
node --test --test-name-pattern='three-agent release demo' test/coord.test.mjs
```

The test creates a temporary project, approves one synthetic Python suite in an isolated store and removes both after the run. Each line appears only after its assertions pass.

```text
Codex owns calc.py. Antigravity waits. Hermes sees calc.py:1.
One approved run, two observers, one passing test.
Changed code invalidates both the old approval and the task hint.
```

The writer holds a checkout reservation. The reader sees a location derived from the previous task. Sharing requires simultaneous requests for the same approved inputs. The final commit changes a function body and proves the next run stops for review.

[Coordination and limits](guide.md#coordination) · [Privacy](privacy.md)
