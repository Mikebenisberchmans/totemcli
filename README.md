# TotemCode CLI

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
- Tab completes commands, agent names and local paths for `/open`, `/add`, `/test` and `/with`. Up and down recall prompts from this process only. A leading space omits an entry from keyboard history. Named checkpoints can still retain the conversation.
- Use `/help` for commands, `/status` to check your settings, Ctrl+C to interrupt a turn and `/quit` to exit. On Unix, interrupting a native worker stops its local process group. Remote requests can keep running and incur charges. An interrupted stream stays out of chat history. No model is downloaded or started.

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

If the check imports a local helper, use `/with helpers.py` after `/test`. You can add up to six supporting files. List them with `/status` and remove them with `/with clear`. Selecting a new test clears the previous helpers. Review the list before running `/solve`, which shares these files with the worker.

1. TotemCode runs the original check. If it passes, the run stops before contacting a model. Missing modules directly referenced by the test entry point and syntax errors in a Python test also stop the run. Import and syntax errors in the selected source remain eligible for repair.
2. The selected model receives the task, selected source, check, supporting files and failure output. It gets at most two attempts, including feedback on the first rejected edit or failing test.
3. Each attempt uses a fresh temporary copy. TotemCode checks whether the source or test inputs changed after routing and before retrying. Only a passing proposal appears for review. Inspect the change for correctness beyond the supplied tests.
4. Use `/apply` to write or `/discard` to drop it. TotemCode rechecks the source, test and supporting files for changes before writing. Resolve a pending change before switching files. Switching to a different file clears the current checks.

**Check scope.** The verifier uses macOS `sandbox-exec` with a clean environment, restricted file access, network disabled, a 30-second deadline and a 64 KiB limit per output stream. Use trusted projects and toolchains. The verifier runs proposed code, so review changes carefully.

- Python supports top-level assertion scripts and standard-library `unittest.TestCase` modules with or without `unittest.main()`. Empty or entirely skipped suites stop the run. Python runs in isolated mode with no site packages or pytest discovery.
- Rust uses `rustc --test`. Select the crate root as the test entry and include the modules it imports with `--file`, `--add` or `--with`. There is no Cargo dependency resolution or general project command runner. The model cannot choose a shell command.

## Change multiple files together

Start with `/open` and add up to three other editable files. All selected sources are sent to the worker on subsequent prompts. Use `/status` to see the selection or `/add clear` to return to the first file. Opening a new primary source also resets the additional selection. Test and helper files stay read-only.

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

Session storage is opt-in. The private `~/.totemcode/NAME.json` checkpoint contains local plaintext, including chat, selected paths, model, team and any pending proposal with its original source and verification inputs. Keep it private. `/close` clears the conversation, attachment, tests and proposal. `/clear` also resets the team to solo.

### Interrupted multi-file writes

If a write stops partway through, start in the same directory and run `totemcode --recover` to see each file's state. Review the original proposal with `totemcode --recover diff`. These commands work offline without a model or named session. Inside the CLI, use `/recover` and `/recover diff`.

| Action | Result |
| --- | --- |
| `--recover finish` | Writes the remaining changes if the original checks, helpers and untouched inputs still match. |
| `--recover undo` | Restores only files that still match the applied version. |
| `--recover keep` | Leaves the project as it is and removes the recovery copy. Use this after reviewing any manual edits. |

Finish and undo both stop if a target is missing or has other edits. A new apply is blocked until recovery is resolved. Recovery never reruns the model.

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
- `/team rust,reviewer` or `--team rust,reviewer` opts into two independent repair attempts in parallel, each with one possible retry. The shorter passing diff in bytes wins, with ties going to the first profile. This can cost up to four model calls. `/team solo` resets the choice. A pinned agent and a team cannot be combined.
- `/race python,review` or `--race python,review` starts two candidates and returns as soon as one passes verification. If one fails, the other can still win. The slower request may continue on a remote server and incur charges. Use `/team solo` to reset. Neither parallel mode writes the file.
- Optional [Totem Router 8B](https://github.com/brandontautuan/totem-router) configuration accepts a server origin, e.g. `http://127.0.0.1:8162`, or a full `/v1/route` or `/v1/chat/completions` endpoint as `TOTEMCODE_ROUTER_URL`. Chat defaults to model ID `totem-router-8b` and accepts `TOTEMCODE_ROUTER_MODEL`. Supply an optional bearer through `TOTEMCODE_ROUTER_KEY`. Abstention, unknown IDs and routing errors stop dispatch. The model and serving infrastructure are separate from this repository.

## Data and limits

Opening a file selects it for future requests. Your provider receives the task, selected source files and any proposed diff on chat turns. Chat retains up to six previous exchanges within 64,000 bytes. Named agents get fresh context. Routing sends the task and candidate descriptions, including shared context. Files, conversation history and private profile instructions are excluded from the routing payload. Keep sensitive data out of prompts, files, test output and descriptions. Path exclusions cannot detect every secret.

Each proposal can replace one unambiguous span per selected file. Choose up to four existing UTF-8 files, each up to 128 KiB. Applying stages every replacement first and preserves permission bits. Symbolic links and hard-linked write targets are excluded. Keep backups for special metadata.

**Multi-file writes have a crash window.** Each file replacement is atomic. If a later replacement fails, TotemCode tries to roll back earlier files whose contents still match its own edits. Concurrent edits during the final rename can still race.

When two or more files change, TotemCode saves a temporary plaintext record in `~/.totemcode/apply-*.txn`, including original and proposed contents, paths and hashes of unchanged inputs. This also applies to unnamed runs. The private directory must be outside your project. The record is removed on success, complete rollback or explicit recovery. An empty lock file can remain. After a hard stop, follow [the recovery steps](#interrupted-multi-file-writes).

## Development

For repeatable CLI timings, router accuracy and a three-way comparison with direct Codex, see the [testing guide](docs/testing.md). The [contributor guide](CONTRIBUTORS.md) covers local checks, submitting a change and getting credit. The [roadmap](docs/roadmap.md) tracks the limits of the current verifier and the methodology for the optional live benchmark.
