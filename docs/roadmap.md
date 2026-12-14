# TotemCode CLI roadmap

A routine task should use a single model. Extra calls should answer a specific question or improve a patch in a way that a check can demonstrate. See the [README](../README.md) for commands available now.

## Next milestones

1. **Reproduce more bugs.** Extend the standalone macOS verifier to additional sandboxed environments and project test runners. Keep a clean copy of the original tests. Distinguish a code failure from a missing toolchain, an interrupted run and an empty test suite.
2. **Review changes across files.** Let the developer approve a set of input and output paths. Verify the combined diff in a fresh copy. A stale input must block the entire change and leave local work intact.
3. **Keep long requests responsive.** Test a delayed first token, a dropped connection, a rate limit and a crash during apply. Show what finished, what was interrupted and whether the provider may still be running. Require a deliberate retry for any action that could repeat a write or incur a charge.
4. **Measure when delegation helps.** Compare the solo model, one specialist and two independent proposals on the same tasks and budget. Report extra calls, elapsed time, wrong assignments and regression failures. Keep delegation opt-in.

## What the initial measurements cover

On 13 December 2026, 30 warm debug launches on a development Mac after five warm-ups took a median 7.50 ms and a 95th percentile 10.61 ms from process start to the first ready prompt in an 82-column pseudo-terminal. These measurements exclude compilation, model loading and inference. A separate loopback test interrupted a 30-second stall and returned to the prompt in 1.62 ms.

The [live comparison](../tests/compare.py) used six synthetic single-file Python repairs, one run each. Both paths used the installed Codex CLI's default model with low reasoning effort. Both passed all six tasks, including held-out assertions. Router 8B was disabled.

| Task | TotemCode solo | Direct Codex CLI |
| --- | ---: | ---: |
| Median without mutation | 4.96 s | 15.11 s |
| Merge half-open ranges | 5.28 s | 16.72 s |
| Quoted CSV fields | 5.58 s | 14.35 s |
| Rotate a list | 4.60 s | 14.06 s |
| Flatten deeply nested lists | 5.26 s | 10.16 s |
| First unique character | 5.38 s | 12.43 s |
| **Median time** | **5.27 s** | **14.21 s** |

TotemCode received the selected file and check directly, ran isolated verification and returned a patch that the benchmark applied. Direct Codex used workspace tools to inspect, edit and test each fixture. The order alternated by task. Timing excluded the final held-out grading step. The small sample and different workflows limit what these times can tell us about other projects. No cost data was collected.

To repeat this comparison on macOS, use a signed-in Codex CLI and run the following from the repository root. **This runs 12 live tasks and may incur charges.**

```sh
cargo build --locked
python3 tests/compare.py --live
```

## Routing checks

The [routing fixtures](../eval/router-cases.jsonl) contain eight synthetic requests with the candidate order reversed for each one. They cover role selection, similar skills with different data access, equivalent reviewers, abstention and instructions embedded in log text. The `ok` field lists the accepted agent IDs, with `NONE` for abstention. The orchestrator cases are for evaluating a router independently. The current CLI requests one specialist.

Score decisions against the answer key and check stability under candidate reordering separately. The [terminal tests](../tests/terminal.py) exercise HTTP contracts against local fixtures. They do not evaluate model accuracy.
