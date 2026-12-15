# Test TotemCLI with and without routing

Use the same checkout for all runs. The local suite runs without a router, weights or provider credentials. It rehearses the comparison with a temporary fake Codex executable and a loopback HTTP server.

```sh
git rev-parse HEAD
cargo build --release --locked
cargo test --locked --all-targets
TC_BUILD=release python3 tests/terminal.py -v
python3 tests/latency.py -n 50 target/release/totemcli
```

For the slow-response and hard-stop checks, use `TC_BUILD=release TC_SLOW_TESTS=1 python3 tests/terminal.py -v` on macOS. This holds a local stream open until the waiting notice appears, then interrupts it mid-answer. A separate test kills only its own temporary CLI process after observing the first file replacement, recovers the group and reopens the session. If the OS schedules the signal after the entire apply, that test reports a skip. The regular tests also construct a partially written group so finish, undo, changed inputs and conflicts are deterministic.

The latency test measures startup, a saved session's `/status` command and a synthetic stream of 6,000 small events with and without session storage. It also creates a proposed edit to a 120 KiB file and verifies that `--resume --diff` returns an identical patch. Saving includes process startup, a loopback model response, validating the edit and writing the checkpoint. Resuming includes process startup, loading the checkpoint, checking the base and printing the diff. To compare two binaries, give the script both paths. It alternates the order and discards three warm-ups.

## Compare one-shot CLI overhead

Build the release binary first. The optional comparison accepts paths to local
executables. It never installs a CLI or needs a provider key. Run it on macOS
or Linux. Omit any optional binary to skip it.

```sh
python3 tests/harness.py -n 30 --pi-bolt /path/to/pi --dsh /path/to/dsh > /tmp/turns.jsonl
python3 tests/harness.py -n 100 --baseline /path/to/previous/totemcli > /tmp/revisions.jsonl
```

Use the native [Pi-Bolt](https://github.com/opensec-git/Pi-Bolt) binary and put
a supported Node version on PATH for [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness).
The adapters were tested with Pi-Bolt 1.4.9, DSH 0.3.0-rc.2 and Node 24.24.0.
Pi runs in offline print mode without session storage. DSH runs its headless
profile with the title call and tools disabled. It still persists a session.
Each CLI gets a temporary home and an empty project. The runner rejects extra
requests, tool schemas, missing prompts, nonzero exits and changed replies.

Each trial starts a fresh process. The runner rotates launch order and skips
two warmups per stream size. Each JSON line gives cumulative milliseconds from
launch to receipt of the request body (`request_ms`), the first stdout bytes
(`first_ms`) and process exit (`wall_ms`). Group by client and event count.
Subtract request time from wall time per trial to isolate response handling
and shutdown. These loopback replays measure CLI overhead. Report live model
latency, correctness and file-edit workflows separately.

## Multi-provider routing

```sh
cargo build --locked
TC_BUILD=debug python3 tests/terminal.py -v -k pool -k test_auto_
```

The pool suite launches independent loopback servers with the same model ID and separate synthetic keys. It covers parallel workers, API and CLI routing, rate limits, account isolation, cost and latency ranking, context estimates, transcript separation, saved selections and an edit through `/apply`. On macOS add `TC_TEST_KEYSTORE=1` to include a disposable Keychain with two saved credentials.

The Auto cases check both router HTTP formats, local continuations, returning to a previous topic, a builder and reviewer across 120 follow-ups, quota and context handoffs, and recovery after restart. They inspect the actual requests sent to each fixture. The fixtures exercise the router protocol without loading model weights. Use `/route keep going` and `/context` in a live Auto session to compare the choice and available room before the next turn.

Regression cases cover negated requests, review failover with a third worker, an explicit pool backup, escaped file contents and one-call limits. The MCP fixture compares the backup’s actual input before and after approval. The macOS verifier tests also change the selected guard after applying a patch and require a new check before reporting a pass.

To test a personal model's routing decisions, use a fresh session with the Rust and Python profiles, no named pool and no external router. Select `/agent auto`. Preview `/route How would you handle an empty input?` before any work, after a Python debugging question and after a Rust compiler question. Check for an abstention on the first preview, then `@python` and `@rust`. Repeat in reverse order. A new question with an explicit language should still change specialists. Live previews can incur usage and replies can vary.

For a manual test with no API calls, start a fresh terminal session with Codex and Claude Code installed and no external router configured. Add `/connect codex @builder` and `/connect claude @review`. Decline saving both. `/route implement pagination` should choose `@builder` and `/route review this diff` should choose `@review`. Use `/pool list` to inspect the two entries. Exit with Ctrl+C twice. Sending an actual task instead of a route preview can incur usage.

## Connections, delegation and cancellation

For Auto routing, run `TC_BUILD=release python3 tests/terminal.py -v -k test_auto_` after a release build. The feedback tests compare the preview with the worker that actually receives the request at several remaining token counts. They also check that the router and backup receive no reviewer text or topic labels.

```sh
TC_BUILD=debug python3 tests/terminal.py -v -k connect -k summon -k ctrl_c -k slash -k mcp
```

The default suite uses local HTTP fixtures and temporary Codex and Claude executables. It checks the hidden paste prompt, rejected credentials, manual model selection, key isolation, two concurrent requests, partial failure, cancellation, draft preservation, and one-shot editing and repair. The HTTP concurrency test synchronizes the first two requests with a barrier so sequential calls cannot pass.

The slash-menu tests press `/` without Enter, scroll through the commands, filter and complete a command and check a fresh prompt. The MCP tests use temporary personal configuration files, a local Python server and loopback HTTP. They check that discovery starts nothing, disabled tools stay hidden, redirects are rejected and cancellations cannot replay a call. They also check the tool picker, Codex app-server protocol, CLI and streaming model approvals and isolation from backups and checkpoints. These tests use synthetic accounts and do not verify third-party OAuth sessions.

For a manual check with a trusted test server, type `/` and select `/mcp`, choose the server and check the destination. Use `/tools` to select a read-only tool. Decline the first request and verify the server received no call. Approve the second one, then run `/mcp off` and confirm that `/tools` asks you to reconnect.

On macOS, add `TC_TEST_KEYSTORE=1` to include a disposable login keychain under a temporary home directory. This checks save, relaunch, endpoint overrides and removal with a synthetic key. The optional test also works on Linux with an unlocked Secret Service and `/usr/bin/secret-tool`, where it creates and removes a temporary entry for a unique loopback URL.

## Desktop and image checks

`python3 tests/desktop.py` is an optional macOS test for the debug build. Set `TC_BUILD=release` for the optimized binary. It compiles a disposable window with Swift and binds to its PID. A loopback worker and simulated Codex and Claude executables propose actions against that window. The test needs Accessibility and checks screenshots only if Screen Recording is already available. It covers scope, secure fields, stale snapshots, manual approval, single-use actions and blocking automatic handoff of desktop data. Normal CI tests the read-only MCP boundary without touching any real window.

The desktop test submits normal chat prompts and direct desktop tasks through each adapter. It checks tool selection, approval for inferred targets, an automatic search, an approved click and a fresh observation. Negative cases cover refusal, a changed window during approval, a repeated ineffective click, interrupted inference and a quota error. The model replies are fixtures. These checks exercise macOS controls and the task loop without evaluating a live model’s decisions.

For a vision adapter, paste a synthetic image with Ctrl+V. Confirm its label, clear it with Esc twice, paste again and submit a question. Use only synthetic images with live providers. A successful transport test alone does not establish the chosen model’s vision capabilities.

On macOS, type a draft, press Ctrl+S and cancel with Esc. Check that the draft survives. Press Ctrl+S again, select part of a disposable test window and verify that one image label appears at the cursor. Backspace should remove just that label. Never point the selector at personal material during a test. The automated capture fixture uses a private temporary file and leaves the system clipboard untouched.

Launch in a 99×41 terminal and expand to 487×98. Confirm the prompt stays near the bottom and the mark stays centered. Leave it idle for 30 seconds. Look for a spin, flip, wobble, orbit, bounce and scatter in the first cycle, each returning to the original pose. Type mid-spin, shrink the terminal and verify the draft is intact. Clear it with Esc twice. Type `?` or `@` and check that the guide appears above the draft. Submit a task to a slow local fixture. The logo and lettering should break into particles for under half a second. Repeat in a fresh session with a fast stream. The first token should clear any remaining particles and stay visible. Check Ctrl+C and resizing during the burst, then send a second message. The effect should only run on the welcome screen. Repeat with `TOTEMCLI_MOTION=off` to verify the still logo.

## Repair acceptance checks

Test the same faulty change with a weak visible check and a stronger private guard. Add an inherited test case next to a passing assertion, then verify that both the visible and guard paths reject the fault. Compare two different passing patches in both orders and with a delayed response. Require empty script stdout on disagreement, a manual `/pick` in an interactive session, and no write before `/apply`.

For a long run, introduce a formatting rule midway, advance beyond the configured history budget, resume the session and inspect the next repair. Change the rule with `/replace` and verify that the old text disappears. Force a rate limit using a loopback service. Check that the backup sees the rule and current task without the intervening chat or guard data.

## Live multi-module repair without a router

Use `python3 tests/project.py --live` on macOS with a signed-in Codex CLI. This can incur up to two worker requests. It creates a disposable Rust project and asks for changes in the parser and formatter. The timer covers the failing baseline, worker attempts and verification. The runner then checks that the project is untouched, applies the reviewed patch to the fixture and grades boundary cases and 10,003 round trips in the isolated verifier. The worker never receives the held-out checks. No Cargo build script runs.

## Check project workflows

Use the [terminal suite](../tests/terminal.py) to exercise planning, import tracing, coordinated file creation, stale reviews, goals across restarts, missing dependencies and isolated comparison checks. The pytest case requires an installed pytest command and a matching Python installation. It skips if pytest is absent. The Cargo case uses a disposable package with an integration test and an empty Cargo home.

For an independent comparison, keep prompts, initial files, model ID, visible checks and hidden grading identical. Record each change to the invocation. Use an empty directory per trial and a different directory for the independent grader. Before calling a worker, confirm that the check fails for the intended reason. Keep missing-dependency results separate from failed assertions.

| Workflow | Invocation or measurement |
| --- | --- |
| Trace imports | Add `--trace` to the question with the same starting file. Require the exact answer and zero file changes. |
| Guided feature | Keep helper modules under `--with`. Select the document with `--add README.md` and the new module with `--create threshold.py`. Check all review paths and grade the combined diff. |
| Whole project | Start again from the broken files. Combine the requirements, use `--project --test checks.py` and add any document and new paths. Report this separately from guided stages. |
| Continuity | Send 100 messages. After every 25, inspect a fixture worker's repair input for the first goal and latest instruction. Kill the temporary CLI after a proposal and confirm that resume makes zero new requests. |
| Routing | Record abstention separately from worker quality. Compare the default with an explicit `--fallback-solo` run and count fallback requests separately. |
| AWS startup | Time the prompt, first route including connection, and warm route separately. The offline connector fixture checks that Solo never starts the tunnel. |

Use `--guard` to reject weak candidates during development. Keep independent evaluation cases out of all worker and guard inputs. An unsupported worker model or a failed workflow makes the comparison command exit unsuccessfully.

## Decide when to use two workers

Use `python3 tests/compare.py --live --delegation --case median` for one case or omit `--case median` to run all six. This uses the same Codex model for solo, a pinned Python specialist, a Python and review pair, and a race between those profiles. It skips the external router and direct native baseline. The same 90-second limit applies per workflow. Each candidate can try twice, so budget up to 12 worker requests per case or 72 for all six.

The summaries include worker attempts and held-out regressions. Attempts count launches, including losing racers. They do not measure billed tokens. Compare passing runs and latency alongside the extra attempts. The automated terminal fixture rehearses the four paths offline with a fake adapter.

## Live router evaluation

**Live runs may incur charges.** Use a running, authorized router. Set `TOTEMCLI_ROUTER_URL` to its origin or supported API path in the current shell. For a private service, run the commands inside the existing tunnel. Supply any required `TOTEMCLI_ROUTER_KEY` via a secret manager. Keep account details and credentials out of logs and source control.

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
| `routed` | TotemCLI `--solve` with `@auto`, one external decision and one selected specialist |
| `totemcli` | TotemCLI `--solve` with one direct Codex worker |
| `codex` | Direct `codex exec` with workspace tools in a fresh temporary project |

Each task starts with the same failing source and visible checks. TotemCLI gives the worker the file, tests and baseline failure, verifies its proposal and permits one retry. The runner applies a passing patch to the disposable project. Direct Codex can inspect, edit and test with its own tools. All paths use low reasoning effort. The order rotates across cases and rounds. The first run uses the router, and a missing routing decision stops the comparison. A valid abstention counts as an unsolved task.

The full comparison runs 18 workflows, including six routing decisions. A worker can make multiple requests. Adding `--rounds 3` triples the workload. To use just the two controls, omit `--router`. Router flags require an explicit router URL, so a missing connection cannot silently turn into personal-model routing.

## Reading the results

The runner emits one JSON object per result followed by summaries. Keep generated logs outside the repo. Record the commit, worker model, router model and version, hardware, run order and whether the model was warm.

- Compare passed tasks first. A fresh grader runs both visible and held-out assertions outside the timed interval. The worker never receives the held-out checks.
- Compare `median_pass_seconds` alongside overall `median_seconds`, failures and retries. A quick failure can lower the overall median. Execution has a 90-second timeout per worker workflow. Final grading is separate.
- Inspect `selected`, `route_ms` and `attempts` on routed repairs. Routing time includes the local HTTP request and decision parsing. It is already part of end-to-end time. All six coding tasks are Python repairs, so `matched_role` reports whether the Python profile was chosen. Use the separate routing set for more varied assignments.
- Compare routed and solo TotemCLI to see the effect of selection and specialist instructions. Compare either to direct Codex as a workflow test. The harnesses use different tools and context. A small sample cannot establish general superiority or cost savings.
