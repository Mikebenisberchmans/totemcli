# Test TotemCode with and without routing

Use the same checkout for all runs. The local suite runs without a router, weights or provider credentials. It rehearses the comparison with a temporary fake Codex executable and a loopback HTTP server.

```sh
git rev-parse HEAD
cargo build --release --locked
cargo test --locked --all-targets
TC_BUILD=release python3 tests/terminal.py -v
python3 tests/latency.py -n 50 target/release/totemcode
```

The latency test measures startup, a saved session's `/status` command and a synthetic stream of 6,000 small events with and without session storage. It also creates a proposed edit to a 120 KiB file and verifies that `--resume --diff` returns an identical patch. Saving includes process startup, a loopback model response, validating the edit and writing the checkpoint. Resuming includes process startup, loading the checkpoint, checking the base and printing the diff. To compare two binaries, give the script both paths. It alternates the order and discards three warm-ups.

## Live router evaluation

**Live runs may incur charges.** Use a running, authorized router. Set `TOTEMCODE_ROUTER_URL` to its origin or supported API path in the current shell. For a private service, run the commands inside the existing tunnel. Supply any required `TOTEMCODE_ROUTER_KEY` via a secret manager. Keep account details and credentials out of logs and source control.

```sh
python3 tests/compare.py --live --routing-only
```

This scores 12 specialist decisions from [the fixture set](../eval/router-cases.jsonl) without invoking Codex. Six cases repeat with the candidate order reversed. Correct abstentions and equivalent reviewers count toward accuracy. `stable_pairs` counts identical decisions across orders, so two valid interchangeable reviewers can score correctly while differing on stability. Selection errors count as failures. The four orchestrator rows are outside the CLI's single-specialist contract.

## Live coding comparison

Use macOS, a signed-in Codex CLI, Git, Python 3 and the same router endpoint. Start with one synthetic task. If the connection and results look right, run the full six-task set separately. The full run includes the smoke task.

```sh
python3 tests/compare.py --live --router --case median
python3 tests/compare.py --live --router
```

For exact model control, append `--model MODEL_ID` to pin the same Codex worker in every path. Otherwise all paths use the installed CLI's default. The comparison clears personal profiles and worker endpoint overrides, and only passes router settings to the routed run.

| Output label | What runs |
| --- | --- |
| `routed` | TotemCode `--solve` with `@auto`, one external decision and one selected specialist |
| `totemcode` | TotemCode `--solve` with one direct Codex worker |
| `codex` | Direct `codex exec` with workspace tools in a fresh temporary project |

Each task starts with the same failing source and visible checks. TotemCode gives the worker the file, tests and baseline failure, verifies its proposal and permits one retry. The runner applies a passing patch to the disposable project. Direct Codex can inspect, edit and test with its own tools. All paths use low reasoning effort. The order rotates across cases and rounds. The first run uses the router, and a missing routing decision stops the comparison. A valid abstention counts as an unsolved task.

The full comparison runs 18 workflows, including six routing decisions. A worker can make multiple requests. Adding `--rounds 3` triples the workload. To use just the two controls, omit `--router`. Router flags require an explicit router URL, so a missing connection cannot silently turn into personal-model routing.

## Reading the results

The runner emits one JSON object per result followed by summaries. Keep generated logs outside the repo. Record the commit, worker model, router model and version, hardware, run order and whether the model was warm.

- Compare passed tasks first. A fresh grader runs both visible and held-out assertions outside the timed interval. The worker never receives the held-out checks.
- Compare `median_pass_seconds` alongside overall `median_seconds`, failures and retries. A quick failure can lower the overall median. Execution has a 90-second timeout per worker workflow. Final grading is separate.
- Inspect `selected`, `route_ms` and `attempts` on routed repairs. Routing time includes the local HTTP request and decision parsing. It is already part of end-to-end time. All six coding tasks are Python repairs, so `matched_role` reports whether the Python profile was chosen. Use the separate routing set for more varied assignments.
- Compare routed and solo TotemCode to see the effect of selection and specialist instructions. Compare either to direct Codex as a workflow test. The harnesses use different tools and context. A small sample cannot establish general superiority or cost savings.
