# TotemCode CLI

[![CI](https://github.com/brandontautuan/totemcode-cli/actions/workflows/ci.yml/badge.svg)](https://github.com/brandontautuan/totemcode-cli/actions/workflows/ci.yml) · [Contribute](CONTRIBUTING.md) · [Report a security issue](SECURITY.md)

```text
             ▟▌
     ˚      ▗█▘
            █▛    ·    ▀▀█▀▀ ▟▀▀▀▙ ▀▀█▀▀ █▀▀▀▀ █▙ ▟█  ▟▀▀▀▀ ▟▀▀▀▙ █▀▀▀▙ █▀▀▀▀
      ✦    ▟█▘           █   █   █   █   █▀▀   █ ▀ █  █     █   █ █   █ █▀▀
          ▟██            █   ▜▄▄▄▛   █   █▄▄▄▄ █   █  ▜▄▄▄▄ ▜▄▄▄▛ █▄▄▄▛ █▄▄▄▄
  ▗▄▄▄▄▄▟████▖   ·
    ▝▀████████▖        /model   Choose a model    /open   Attach a file
       ▜████████▄▄▖    @name    Ask an agent      /edit   Propose a change
   ·    ███▀▘
        ▜█▘    ✧
```

TotemCode is a Rust coding assistant for one developer. Bring your own model, reproduce a failing test and review the proposed fix in your terminal. You control when to call another agent and when to write a change.

[Quick start](#quick-start) · [Personal profiles](#personal-profiles) · [Roadmap and measurements](docs/roadmap.md) · [Contributors](CONTRIBUTORS.md) · [MIT license](LICENSE)

## Quick start

Use a recent stable Rust toolchain. Build from the repository root and preview the monochrome welcome screen without contacting a model.

```sh
git clone https://github.com/brandontautuan/totemcode-cli.git
cd totemcode-cli
cargo build --release --locked
cargo run --quiet --locked --example welcome
TC="$PWD/target/release/totemcode"
"$TC" --help
```

Start `"$TC"`. Select an installed Codex CLI or Claude Code by typing its displayed number. Type `/model` to browse server models. You can also type `/model NAME` directly. Startup only checks which CLIs are on your PATH. A normal prompt uses one model. Routing and parallel workers are opt-in.

To install the command for use in other projects, run `cargo install --path . --locked`. Start `totemcode` from the directory you want to work in.

### Choose a model

- Select `codex` or `codex:MODEL_ID` for an ephemeral read-only Codex request in an empty temporary directory. Responses are buffered. The CLI uses low reasoning effort and a five-minute deadline. Requests use your account and may incur charges.
- Select `cli:claude` or `cli:claude:sonnet` to use your installed Claude Code account. TotemCode requests restricted safe mode, no tools, no MCP servers and no session persistence. This requires a Claude Code version with these options. Managed organization policies still apply. Requests are buffered with a five-minute deadline and may incur charges. A model named `claude` still uses the HTTP endpoint.
- For an OpenAI-compatible server, set `TOTEMCODE_BASE_URL` to the API root including `/v1` and `TOTEMCODE_MODEL` to its model ID. The default endpoint is local Ollama at `http://127.0.0.1:11434/v1`. Use `/model` to list HTTP models and `/model NAME` to switch. Supply `TOTEMCODE_API_KEY` through a secret manager if needed and explicitly set the base URL. Use HTTPS outside loopback. HTTP chat supports streaming, with a five-minute read timeout and a 30-minute request limit.
- Type `/default` to remember the current model on this computer. TotemCode stores the model ID and a hash of the server URL in `~/.totemcode/default-model`. The preference only applies to new interactive sessions on the same endpoint. Explicit model flags, environment settings and resumed sessions take precedence. Use `/default clear` to forget it.
- Tab completes commands, agent names and local paths for `/open`, `/add`, `/test`, `/pytest`, `/guard` and `/with`. Up and down recall prompts from this process only. A leading space omits an entry from keyboard history. Named checkpoints can still retain the conversation.
- Use `/help` for commands, `/status` to check your settings, Ctrl+C to interrupt a turn and `/quit` to exit. On Unix, interrupting a native worker stops its local process group. Remote requests can keep running and incur charges. An interrupted stream stays out of chat history. No model is downloaded or started.

## Start with the task

For a focused repair, start with `/open` and `/test`. A normal question or Solo repair skips repository discovery, the router and other workers. When you need more context, choose a starting point.

| Starting point | Preview locally | Make a request |
| --- | --- | --- |
| A tracked regression in Git | `/plan fix parse_amount` | `/fix` rechecks the plan and works on one implementation file |
| A question about a call chain | `/open api.py` then `/trace` | `/trace Where does the default limit come from?` |
| A test covering several modules | `/test checks.py` then `/project` | Add any extra paths, then `/solve TASK` |

Use a fresh selection for each example. `/close` clears session context and discards a pending change. Review the displayed scope before sending it. `/fix TASK` discovers and attempts the repair in one command. An ambiguous match stops before a model call.

```sh
"$TC" --plan "repair parse_amount"
"$TC" --model codex --fix "repair parse_amount"
"$TC" --model codex --file api.py --trace "Where does the default limit come from?"
"$TC" --model codex --project --test checks.py --add README.md --create threshold.py \
  "Add a low-stock alert and document the new API"
```

`/plan` uses tracked Python and Rust files, considers up to 128 test roots and reads up to 8 MiB. `/trace` and `/project` follow simple static Python imports and Rust module declarations up to 16 files or 96 KiB. Inside Git, automatic discovery uses tracked paths. Outside Git, tracing follows eligible files under the current directory. Dynamic imports, custom module layouts and package dependencies can require manual selection. `/trace` shares the linked files for that question only. `/project` selects implementation files for editing. Checks and files already selected with `/with` stay read-only.

## Repair a bug

Try this in the same shell after exiting the CLI. The example creates an isolated disposable project and makes a live model request. It requires macOS and Python 3.

```sh
(
  cd "$(mktemp -d)" || exit 1
  printf '%s\n' 'def add(left, right): return left - right' > maths.py
  printf '%s\n' 'from maths import add' 'assert add(2, 3) == 5' 'assert add(-2, 1) == -1' > checks.py
  "$TC" --model codex --solve --file maths.py --test checks.py \
    "Fix addition for positive and negative numbers"
)
```

The original file stays unchanged. Progress goes to stderr and the proposed unified diff goes to stdout. Use `--check --file maths.py --test checks.py` for a local test without calling a model. Add up to six supporting files with repeated `--with PATH` flags.

For interactive review in your own project, start `"$TC" --model codex` in its root. Use your project's relative paths.

```text
/open maths.py
/test checks.py
/solve Fix addition for positive and negative numbers
/diff
/apply
/check
```

If the check imports a local helper, use `/with helpers.py` after `/test`. You can add up to six supporting files. List them with `/status` and remove them with `/with clear`. Selecting a new test clears the previous helpers and guards. Review the list before running `/solve`, which shares these files with the worker.

1. TotemCode runs the original check. If it passes, the run stops before contacting a model. Missing modules, inactive checks and Python test syntax errors also stop the run. A failing assertion or syntax error in the implementation can start a repair.
2. The selected model receives the task, selected source, check, supporting files and failure output. It gets at most two attempts, including feedback on the first rejected edit or failing test.
3. Each attempt uses a fresh temporary copy. TotemCode checks whether the source or test inputs changed after routing and before retrying. Only a passing proposal appears for review. Inspect the change for correctness beyond the supplied tests.
4. Use `/apply` to write or `/discard` to drop it. TotemCode rechecks the source, test and supporting files for changes before writing. Resolve a pending change before switching files. Switching to a different file clears the current checks.

**Check scope.** The verifier uses macOS `sandbox-exec` with a clean environment, restricted file access, network disabled, a 30-second deadline and a 64 KiB limit per output stream. Use trusted projects and toolchains. The verifier runs proposed code, so review changes carefully.

| Entry point | What runs |
| --- | --- |
| `/test checks.py` | Executed assertions, synchronous zero-argument `test_*` functions and standard-library `unittest.TestCase` suites. No site packages. |
| `/pytest tests/test_api.py` | One pytest file with the selected Python installation’s packages. Automatic plugins, conftest, project configuration and caches are disabled. Requires pytest installed for that interpreter. |
| `/test src/lib.rs` | A Rust test root built with `rustc --test`. Include its modules through `/project`, `/add` or `/with`. |
| `/test Cargo.toml` | A self-contained package compiled with `cargo test --offline --no-run --tests` and a private empty Cargo home. Run the resulting test binaries in a separate read-only sandbox. Select integration tests and an optional lockfile with `/with`. No registry downloads, build scripts or doctests. |

`--pytest PATH` replaces `--test PATH` in scripts. For Cargo, try `--project --test Cargo.toml --with tests/api.rs --check`. Only the selected files enter the sandbox. Check the reported counts. A green result covers these checks, and can still miss other bugs.

Add up to three independent `/guard PATH` or `--guard PATH` checks. Use standalone scripts or Rust test roots as guards. Each runs separately with the selected sources and helpers. TotemCode keeps the guard contents and results out of worker prompts. A guard failure blocks acceptance. If only the guard fails at baseline, provide a visible regression for the worker.

## Change multiple files together

Start with `/open` or `/project`. Use `/add PATH` for an existing file and `/create PATH` for a new file in an existing directory. Select at most eight editable paths. A new path must remain absent through review. All selected sources are sent to the worker on subsequent prompts. Use `/status` to see the selection or `/add clear` to return to the first file. Reopening the same primary file preserves chat, selection, tests and pending work. Opening a different primary source resets the additional selection. Test and helper files stay read-only.

```text
/open parser.py
/add formatter.py
/test checks.py
/solve Preserve quoted fields through parsing and formatting
/diff
/apply
/check
```

For scripts, use `--file parser.py --add formatter.py --test checks.py --solve "Preserve quoted fields"`. A worker receives a numbered list of editable files. Each candidate is tested as a complete set in one isolated copy. Review the entire diff before applying. The CLI rechecks even the selected files the worker left unchanged.

For a change that has no failing regression, use `/edit`. You can attach `/test` and `/with` before or after requesting an untested edit. Use `/check pending` to test it locally without a model call. A failed or interrupted check blocks `/apply` until the proposal passes or you discard it. Plain `/check` always tests the current files on disk.

## Explore and edit

```text
/find pub fn welcome
/open src/lib.rs
Explain how the compact logo is selected.
/edit Change the welcome question to "What should we build?"
/diff
/discard
```

`/find` searches tracked files with Git and lists up to 30 filenames locally. Use `/open #1`, `/add #2`, `/test #3` or `/with #4` to pick a numbered result. Narrow the search to see matches beyond the first 30. `/edit` produces an untested proposal. A one-shot edit also prints a patch for review. A prompt from stdin is treated as data, including a leading agent mention.

```sh
"$TC" --model codex --file src/lib.rs "Explain the width thresholds"
"$TC" --model codex --edit --file src/lib.rs "Improve the greeting"
```

## Save and recover

```sh
"$TC" --model codex --session parser
"$TC" --resume parser --diff
"$TC" --resume parser
```

Use the first command once. After exiting, the second prints a pending patch, if any. The third restores the session in the same working directory with the same provider endpoints and agent profiles. A lock prevents concurrent use. After a crash, TotemCode restores the last checkpoint without replaying a request or reapplying a change. There is no background worker or mid-response continuation.

Use `/memory` to inspect the retained goal and recent instruction. The first successful Solo chat request becomes the session goal. The latest successful Solo request follows into repairs on the same model, even after older chat turns roll off. Each retained instruction is limited to 4,096 characters. `/goal TEXT` or `--goal TEXT` pins a requirement for all selected workers, including a different specialist model. `/goal clear` forgets the goal, recent instruction and chat. Changing the model or closing context also forgets them.

Session storage is opt-in. The private `~/.totemcode/NAME.json` checkpoint contains local plaintext, including chat, goals, selected paths, model, fallback preference, team and any pending proposal with its original source and verification inputs. Keep it private. `/close` clears the conversation, attachment, tests and proposal. `/clear` also resets the team to solo.

### Interrupted multi-file writes

If a write stops partway through, start in the same directory and run `totemcode --recover` to see each file's state. Review the original proposal with `totemcode --recover diff`. These commands work offline without a model or named session. Inside the CLI, use `/recover` and `/recover diff`.

| Action | Result |
| --- | --- |
| `--recover finish` | Writes the remaining changes if the original checks, helpers and untouched inputs still match. |
| `--recover undo` | Restores only files that still match the applied version. |
| `--recover keep` | Leaves the project as it is and removes the recovery copy. Use this after reviewing any manual edits. |

Finish and undo stop on conflicting edits. Undo removes a file created by this patch only if its contents still match. A new apply is blocked until recovery is resolved. Recovery never reruns the model.

## Personal profiles

When Codex and Claude Code are installed, the default roster gives you direct shortcuts without a profile file.

```text
@codex Explain this parser
@claude Review the pending diff for regressions
/team codex,claude
/solve Fix the failing round-trip test
/team solo
```

Each direct request uses that CLI’s account and sends it the selected context. Pairing two providers sends the task and inputs to both. `@auto` can choose among the configured specialists. To let the router choose a particular CLI, give a specialist that model in your custom profile file. Custom rosters replace the built-in names and shortcuts.

The built-in profiles `@rust`, `@python` and `@review` follow the selected model. Type `/agents` to list them. A custom profile file replaces this roster. The [example file](examples/agents.json) pins all three to the Codex CLI.

Use `/route Fix a Rust compiler error` or `"$TC" --model codex --route "Fix a Rust compiler error"` to ask the router without launching a worker. The command-line form prints JSON with `agentId`, `abstained` and `route_ms`. This still makes one routing call. To try the example profile file, run the following from the repo root.

```sh
TOTEMCODE_AGENTS="$PWD/examples/agents.json" "$TC" --model codex
```

For your own profiles, set `TOTEMCODE_AGENTS` to the path of an owner-controlled JSON file outside your repo. Replace the model IDs with available ones. Each profile can use the configured HTTP server, `codex` or `cli:claude`.

```json
[
  {
    "id": "rust",
    "name": "Rust developer",
    "model": "local-coder",
    "capabilities": ["fix Rust code", "explain compiler errors"],
    "sharedContext": "Selected Rust source file"
  },
  {
    "id": "reviewer",
    "name": "Reviewer",
    "model": "codex",
    "capabilities": ["review diffs", "check compatibility"],
    "instructions": "Prioritize behavior changes. Give a concrete failing input when possible."
  }
]
```

- `/agents` lists profiles. `@reviewer check this change` sends a turn directly to that profile. Use `/solve @rust repair the parser` to pin a specialist.
- `/route TASK` shows a selection without launching the specialist. `@auto TASK` and `/solve @auto TASK` use the selected specialist. Leave `TOTEMCODE_ROUTER_URL` unset to let your selected personal model choose. Ordinary prompts and solo solves skip routing.
- `/team rust,reviewer` or `--team rust,reviewer` starts two independent repairs with one possible retry each. This can cost up to four worker calls. A pinned agent and a team cannot be combined.
- `/race python,review` or `--race python,review` waits up to 600 ms after the first pass for another result. A slower request may continue remotely and incur charges. Use `/team solo` to reset either mode.
- If two different patches pass, a bounded heuristic can compare nearby inputs for simple numeric Python assertions. A proposal must preserve a strict superset of observed behavior to win this comparison. The heuristic can be wrong. Prefer independent guards. A tie produces no script patch and offers `/pick NAME` in the interactive session. Review before applying.
- Optional [Totem Router 8B](https://github.com/brandontautuan/totem-router) configuration accepts a server origin, e.g. `http://127.0.0.1:8162`, or a full `/v1/route` or `/v1/chat/completions` endpoint as `TOTEMCODE_ROUTER_URL`. Chat defaults to model ID `totem-router-8b` and accepts `TOTEMCODE_ROUTER_MODEL`. Supply an optional bearer through `TOTEMCODE_ROUTER_KEY`. By default, abstention stops dispatch. Use `--fallback-solo` or `/fallback solo` to make one direct worker selection on explicit abstention. This can incur additional charges. `/fallback off` restores the default. Routing errors and unknown IDs always stop dispatch. `/route` only previews the decision. The model and serving infrastructure are separate from this repository.

### Private AWS connector

If you already have an owner-controlled `~/.local/share/totemcode/connect.sh`, start with `--aws` or the [example launcher](examples/totemcode-aws). The first `/route` or `@auto` request opens the connection. Subsequent routes reuse it until exit or disconnection. Startup, local commands and Solo work require no AWS connection.

The executable connector should open its own loopback tunnel, set the router URL and credentials for its child, invoke `"$@"` with stdin and stdout reserved for that child, and clean up on exit. Use the native loopback route endpoint. Keep the connector and account configuration outside the repository. No infrastructure is provisioned by the launcher.

## Data and limits

Opening a file selects it for future requests. Your provider receives the task, selected source files and any proposed diff on chat turns. Chat retains up to six previous exchanges within 64,000 bytes. Named agents get fresh context. Routing sends the task and candidate descriptions, including shared context. Files, conversation history and private profile instructions are excluded from the routing payload. Keep sensitive data out of prompts, files, test output and descriptions. Path exclusions cannot detect every secret.

Each proposal can replace one unambiguous span per selected file. Choose up to eight UTF-8 files, each up to 128 KiB. A new file requires the entire new contents. Applying stages every replacement first and preserves permission bits. Symbolic links and hard-linked write targets are excluded. Keep backups for special metadata.

**Multi-file writes have a crash window.** Each file replacement is atomic. If a later replacement fails, TotemCode tries to roll back earlier files whose contents still match its own edits. Concurrent edits during the final rename can still race.

When two or more files change, TotemCode saves a temporary plaintext record in `~/.totemcode/apply-*.txn`, including original and proposed contents, paths and hashes of unchanged inputs. This also applies to unnamed runs. The private directory must be outside your project. The record is removed on success, complete rollback or explicit recovery. An empty lock file can remain. After a hard stop, follow [the recovery steps](#interrupted-multi-file-writes).

## Development

For repeatable CLI timings, router accuracy and a three-way comparison with direct Codex, see the [testing guide](docs/testing.md). Run `make check` for local checks with synthetic fixtures. The [contribution guide](CONTRIBUTING.md) covers setup, platform requirements and submitting a change. The [roadmap](docs/roadmap.md) tracks the limits of the current verifier and the methodology for the optional live benchmark.
