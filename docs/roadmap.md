# TotemCode CLI roadmap

A routine task should use a single model. Extra calls should answer a specific question or improve a patch in a way that a check can demonstrate. See the [README](../README.md) for commands available now.

## Current scope

- The macOS verifier covers standalone scripts, Python `unittest`, scoped pytest files, Rust test roots and self-contained offline Cargo packages. The [project fixture](../tests/project.py) exercises a two-module repair. Dependency-heavy builds, custom plugins and additional operating systems still need separate isolation and compatibility tests.
- [Recovery](../README.md#interrupted-multi-file-writes) records the state of a multi-file apply. A macOS test interrupts a disposable CLI during replacement. This tests a process crash. A power loss or storage failure can have different effects.
- The [terminal suite](../tests/terminal.py) checks delayed first tokens, cancellation of native launchers and their workers, unfinished streams and named session recovery.
- The [comparison runner](testing.md) can measure solo work, one specialist, two proposals and a race. Keep extra workers opt-in. Live performance across real repositories and model combinations still needs independent measurement.

## Guided project and continuity checks

On 13 December 2026, Solo with a pinned Codex worker and low reasoning effort passed three general tasks and five linked inventory project stages. The general cases covered a five-file trace, a cache review and Rust UTF-8 clipping. After restoring the exception name expected by the external grader, all five project stages ran again from the original files. They took 42.42 seconds in total with one worker attempt per stage. No reference implementation was inserted. The trace used `--trace`. The final stage explicitly selected a document and a new module.

A separate combined prompt with `--project` produced a seven-file patch in 27.76 seconds on one attempt. It passed the 20 assertions in the cumulative and held-out checks. This single experiment combined the five requirements up front. It does not measure unattended hour-long work.

The loopback continuity replay sent 100 chat turns and four repairs. All four repairs received the original goal and latest user instruction. All four pending patches survived termination and reopened without a worker request. This measures input delivery and recovery. The live model's use of retained instructions needs separate evaluation. Native Codex and Router 8B were not rerun in this series.

An 80-sample alternating local run compared the project build with `1eaebcd`. Median startup was 3.81 ms versus 3.91 ms and a 6,000-event stream took 2.41 ms versus 2.45 ms. Saving a 120 KiB proposal took 19.12 ms versus 18.18 ms. These timings exclude inference. A separate launcher test with a simulated 3.38-second connector delay reached the prompt in 6.55 ms at the median across 30 trials. The first route paid the connection cost. This test used loopback and did not measure AWS inference.

## Multi-module smoke test

On 13 December 2026 a single live Codex run without a router repaired the parser and formatter in the synthetic Rust project in 10.28 seconds on the first attempt. It passed held-out invalid input, overflow and formatting checks and 10,003 round trips. The time includes the baseline and candidate verification, excluding external patch application and held-out grading. One fixture does not measure comparative quality.

## Recovery build latency

On 13 December 2026, the [latency test](../tests/latency.py) alternated two release binaries copied into the same temporary directory on the same Mac. Each had three warm-ups and 80 measured runs. The control was `0287b1a`. These are local timings without inference.

| Local task | Control median | Recovery median | Control p95 | Recovery p95 |
| --- | ---: | ---: | ---: | ---: |
| First prompt | 3.54 ms | 3.50 ms | 4.74 ms | 4.94 ms |
| Saved session `/status` | 0.07 ms | 0.07 ms | 0.13 ms | 0.13 ms |
| 6,000 events without session storage | 2.35 ms | 2.28 ms | 3.06 ms | 3.03 ms |
| 6,000 events with session storage | 12.98 ms | 13.71 ms | 15.85 ms | 16.84 ms |
| Propose and save a 120 KiB edit | 18.59 ms | 18.67 ms | 24.73 ms | 22.93 ms |
| Resume and print that diff | 4.40 ms | 4.26 ms | 6.41 ms | 6.02 ms |

The biggest median difference was a 0.73 ms slowdown for the saved stream. This run keeps both durable checkpoints. The benchmark does not measure the additional disk writes during a multi-file apply.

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
