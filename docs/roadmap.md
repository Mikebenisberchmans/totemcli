# TotemCode CLI roadmap

A routine task should use a single model. Extra calls should answer a specific question or improve a patch in a way that a check can demonstrate. See the [README](../README.md) for commands available now.

## Next milestones

1. **Reproduce more bugs.** Extend the standalone macOS verifier to additional sandboxed environments and project test runners. Keep a clean copy of the original tests. Distinguish a code failure from a missing toolchain, an interrupted run and an empty test suite.
2. **Recover from interrupted writes.** Combined verification, stale input checks and rollback on write errors cover groups of up to four selected source files. Add explicit per-file recovery options after power loss during a group of replacements.
3. **Keep long requests responsive.** Extend coverage for delayed first tokens and long-running native workers. Keep tests for interrupted streams and recovery after a file replacement. Show what finished, what was interrupted and whether the provider may still be running. Require a deliberate retry for any action that could repeat a write or incur a charge.
4. **Measure when delegation helps.** Compare the solo model, one specialist and two independent proposals on the same tasks and budget. Report extra calls, elapsed time, wrong assignments and regression failures. Keep delegation opt-in.

## Streaming and session recovery

On 13 December 2026, a second [local comparison](../tests/latency.py) alternated the release build at `d020395` with the build that buffers checkpoint I/O and parses stream fields directly. Each binary had three warm-ups and 50 measured runs on the same Mac. The large-file case restores a pending edit and checks its diff byte for byte. The HTTP fixture runs on loopback without model inference.

| Local task | Previous median | Updated median | Previous p95 | Updated p95 |
| --- | ---: | ---: | ---: | ---: |
| First prompt | 3.41 ms | 3.08 ms | 7.88 ms | 3.82 ms |
| 6,000 events without session storage | 3.92 ms | 1.97 ms | 5.04 ms | 2.23 ms |
| 6,000 events with session storage | 15.53 ms | 12.88 ms | 18.89 ms | 15.56 ms |
| Propose and save a 120 KiB edit | 33.07 ms | 17.35 ms | 39.40 ms | 20.93 ms |
| Resume and print that diff | 112.63 ms | 3.80 ms | 120.30 ms | 6.29 ms |

Startup and disk timing vary with system load. Compare builds within a single run. The saved session still uses an exclusive lock, an atomic replacement and file and directory synchronization.

## Initial release build measurements

On 13 December 2026, [the latency test](../tests/latency.py) alternated the initial release build at `30bc0ee` with the updated release build on the same Mac. Each column uses 50 samples after three warm-ups per binary, with an 82-column pseudo-terminal and a preselected model. The loopback stream delivers 6,000 one-character events. Its timing includes two durable session checkpoints and terminal output. These measurements exclude model inference.

| Local task | Initial median | Updated median | Initial p95 | Updated p95 |
| --- | ---: | ---: | ---: | ---: |
| Process start to first prompt | 6.57 ms | 4.47 ms | 8.79 ms | 6.01 ms |
| Saved session `/status` | 10.69 ms | 0.08 ms | 12.92 ms | 0.17 ms |
| Loopback stream to next prompt | 30.71 ms | 15.51 ms | 35.97 ms | 19.63 ms |

See the [testing guide](testing.md) for the three-way comparison and router scorecard. The earlier two-way sample below predates the new runner.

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

To run the current two-way comparison on macOS, use a signed-in Codex CLI and run the following from the repository root. **This runs 12 live tasks and may incur charges.**

```sh
cargo build --release --locked
python3 tests/compare.py --live
```

## Routing checks

The [routing fixtures](../eval/router-cases.jsonl) contain eight synthetic requests with the candidate order reversed for each one. They cover role selection, similar skills with different data access, equivalent reviewers, abstention and instructions embedded in log text. The `ok` field lists the accepted agent IDs, with `NONE` for abstention. The orchestrator cases are for evaluating a router independently. The current CLI requests one specialist.

Score decisions against the answer key and check stability under candidate reordering separately. The [terminal tests](../tests/terminal.py) exercise HTTP contracts against local fixtures. They do not evaluate model accuracy.
