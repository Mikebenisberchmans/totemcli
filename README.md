# TotemCLI

[![CI](https://github.com/brandontautuan/totemcli/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/brandontautuan/totemcli/actions/workflows/ci.yml) · [Contribute](CONTRIBUTING.md) · [Report a bug](https://github.com/brandontautuan/totemcli/issues/new?template=bug.yml) · [Request a feature](https://github.com/brandontautuan/totemcli/issues/new?template=feature.yml) · [Security](SECURITY.md)

```text
  ✦  TotemCLI  v0.5.1
     ~/workspace

                                          ⢀⣀
                                         ⢀⣾⣿⠁   ⠠⡦
                             ⣀⣆⡀         ⣼⣿⡇⡀  ⠠  ⠠⠄⠤⣀⡀
                              ⠃      ⠠  ⣼⣿⣿         ⢀⡠⠏
                               ⠄ ⢴⣷⣶⣶⣤⣴⣾⣿⣿⣏    ⢀  ⠐⠂⠁
                           ⢐ ⠁    ⠙⠻⢿⣿⣿⣿⣿⣿⣿⣦⣂
                           ⠈ ⠂ ⠂  ⠂ ⠸⣿⣿⣿⣿⣿⣿⣿⣿⣿⣶     ⠐
                                 ⢴⠄  ⢻⣿⣿⡿⠛⠉ ⠈⠉⠉
                                     ⠈⠉⠉

                            ⣀⣿⣇⡀ ⢀⣀⣀  ⣀⣿⣇⡀ ⢀⣀⣀  ⣀⣀⣀ ⣀⣀
                            ⠛⣿⡟⠃⢰⣿⠛⢻⣷ ⠛⣿⡟⠃⢰⣿⣛⣻⣷ ⣿⡟⢹⣿⠟⢻⣧
                             ⠿⣷⡆⠈⠿⣶⡾⠏  ⠿⣷⡆⠈⠿⣶⡶⠆ ⣿⡇⢸⣿ ⢸⣿

  ❯ What should we build?                      Ctrl+S screenshot   Ctrl+V paste

    Auto edits ⇧Tab  Codex CLI  ·  solo  ·  balanced  ·  auto backup → Claude Code
```

TotemCLI is a Rust coding assistant for one developer. Bring your own model, ask for a feature or fix, and see the diff in your terminal. Starting with v0.5.0, interactive edits write to your workspace by default. Press **Shift+Tab** to review before writing.

[Quick start](#quick-start) · [Personal profiles](#personal-profiles) · [Roadmap and measurements](docs/roadmap.md) · [MIT license](LICENSE)

[Contributors](CONTRIBUTORS.md) · [@brandontautuan](https://github.com/brandontautuan) · [@gauravch-code](https://github.com/gauravch-code) · [@deva670](https://github.com/deva670)

## Quick start

With Node.js and npm, run `npx totemcli@latest` inside your project. To keep both `totem` and `totemcli` on your PATH, install globally.

```sh
npm install -g totemcli@latest
totem
```

The npm package contains native Rust binaries for macOS and Linux on arm64 and x64. It runs without an install script or a model download.

### Updates

A green **↑ Update available** notice shows your installed and available versions. Type `/update` to see the command for your installation. Run it in your shell, then restart TotemCLI. For a manual install, use the [release downloads](https://github.com/brandontautuan/totemcli/releases/latest).

Interactive startup checks public npm version metadata in the background, at most daily after a successful check. It caches the versions and check time in `~/.totemcode/release-status`. Failed checks retry on a later startup after an hour. The request carries no project files, chat, credentials or model settings. Nothing installs automatically. Set `TOTEMCLI_NO_UPDATE_CHECK=1` or `NO_UPDATE_NOTIFIER=1` to opt out. Scripts and CI skip the check.

### Check your setup

Run `totemcli doctor` to check saved settings, the private state directory and the versions of Codex and Claude Code on your PATH. It runs local version commands without making a model request. The report shows configuration variable names and omits their values, including endpoint URLs. On macOS it also checks `sandbox-exec`, Clang, Python and the optional pytest package. A failed required check returns exit code 1.

### Install with Rust

With [stable Rust](https://rustup.rs/), you can build the current version from GitHub.

```sh
cargo install --locked --git https://github.com/brandontautuan/totemcli.git totemcli
totemcli
```

Rerun the install command to update. For the shorter command, add `alias totem=totemcli` to your shell profile if the name is free. The examples below use `TC=totemcli`.

<details>
<summary>Build from a checkout and preview the welcome screen</summary>

```sh
git clone https://github.com/brandontautuan/totemcli.git
cd totemcli
cargo build --release --locked
cargo run --quiet --locked --example welcome
TC="$PWD/target/release/totemcli"
"$TC" --help
```

Run `make install` to install from the checkout.

</details>

### Start a conversation

Type your task. TotemCLI uses your configured or saved model. Otherwise it looks on your PATH for Codex CLI first, then Claude Code. Startup runs neither CLI and makes no model request. Without an installed CLI, use `/connect` to add an API key or `/models` to browse your configured server. Solo runs one worker at a time. Routing and extra workers are opt-in. You can [ask for a second opinion in the conversation](#fix-a-bug-with-a-swarm).

**Automatic backup is on for fresh interactive setups.** With both CLIs installed, the line below the prompt shows which account can take over on a usage limit. Sign in to each CLI you want to use. A handoff shares the task and selected inputs with that provider and can incur charges. Use `/backup off` before your first request to stay on one account, then `/default` to remember that choice.

Open `/settings` to change edit permissions, the model, routing, context budget or backup. Use ↑ and ↓ and Enter, or type the item's number and press Enter. Use `/default` to save your choices. Press `/` to open the command menu immediately. Type to filter, move with ↑ or ↓, then use Tab to fill the draft or Enter to open a menu. Commands that change state need the full command before they run. Use `/help` for the full list or `NO_COLOR=1` for plain output.

The new command reads existing `~/.totemcode` preferences and sessions. `TOTEMCLI_*` settings take priority over legacy `TOTEMCODE_*` names. Keep an endpoint and its key under the same prefix. A new endpoint never inherits a key from the old prefix. A legacy router URL combined with only a new router key stops with a configuration error.

### Choose when to write

**Shift+Tab** switches between two modes without sending your draft. The footer shows the active mode. You can also open `/permissions` or type a command directly.

| Mode | What happens after an edit request |
| --- | --- |
| **Auto edits** · `/permissions auto` | TotemCLI shows the diff and writes the selected workspace files. An edit with no configured checks can be untested. |
| **Ask first** · `/permissions ask` | TotemCLI shows the diff and waits. Type `y` to write or `n` to discard. You can ask follow-ups and say “apply it” later. |

Use `/default` to save the mode with your current model setup. To start in review mode across setups, run `TOTEMCLI_PERMISSIONS=ask totem`. In the live follow-up editor you can switch to **Ask first** before a worker finishes. Switching back to Auto only grants permission for new requests. A pending, recovered or manually selected patch still needs approval. Use `/diff` for a pending patch or the last written change in this chat.

Both modes reject stale inputs, failed checks and blocked reviews. If `/edit` skips a selected test or guard, the patch stays pending so you can run `/check pending`. One-shot `--edit` and `--solve` print proposals. The edit switch leaves desktop controls, MCP approvals and the restrictions on native workers unchanged.

For a single proposal, try `/edit fix the add function, ask me first`. TotemCLI recognizes phrases such as “dry run”, “let me review it first” and “don’t make any changes” locally. Natural language can be ambiguous. To require approval on every edit, set `/permissions ask` and save it with `/default`.

### Connect an API key

1. Enter `/connect` and choose OpenAI, Anthropic, Google Gemini, OpenRouter or a custom OpenAI-compatible server. You can also go straight to `/connect openai`, `/connect anthropic`, `/connect gemini`, `/connect openrouter` or `/connect custom`.
2. Check the displayed destination. For a custom server, enter its API root, including any version prefix. Use HTTPS except on loopback.
3. Paste the key **only at the hidden prompt** and press Enter. Use your terminal’s normal paste shortcut. Never put a key in a command, chat message or project file.
4. Pick a model by number or enter its exact chat model ID. Type `/filter` with a search term in place of `filter` to narrow a long list. Confirm the model even if the server lists just one. A server without a catalog can accept an ID directly.
5. Type `y` to save the key in macOS Keychain or Linux Secret Service (with `/usr/bin/secret-tool`) and use that model by default. Press Enter to use it for this session. Without an OS store, the connection lasts for this session.

Setup checks the provider’s catalog. OpenRouter also gets a key check. No inference runs until you send a task. Some servers expose public catalogs, and some listed models cannot answer chat requests. A successful list alone does not confirm inference access. API usage may incur charges.

The private settings directory stores saved server URLs and preferences. Keys stay in memory or the OS store, separate from the router and local CLI processes. TotemCLI retrieves a saved key on first use. On startup, explicit shell settings take priority. Scripts continue to use their own configuration. Use `/connect` to switch to another saved server. Use `/disconnect` to drop the current connection and remove its saved key if it was persistent. Revocation is managed by the provider.

Changing API connections clears the current conversation and loads any notes for the selected model and endpoint. Two accounts on the same endpoint can share those notes. Use `/memory off` to erase and disable them before switching accounts. Selected files and pending edits stay attached. Use `/close` to detach them before the next request. Named checkpoints are bound to one endpoint. Start a fresh session to change that endpoint.

### Route between providers

Type `/pool` in a fresh session, choose **Add a model…**, select a provider and name the worker. Repeat for each model. You can mix API accounts, installed CLIs and loopback servers. An ordinary `/connect` keeps the original single-provider flow. Only named connections join the pool.

Here is a setup with an API model for quick questions, the installed Codex CLI for implementation and the installed Claude Code CLI for review.

```text
/connect openai @fast
/connect codex @builder
/connect claude @review
/pool list
/route review this patch for regressions
/agent auto
```

The same syntax works with `/connect anthropic @review`, `/connect gemini @fast`, `/connect openrouter @builder` or `/connect custom @local`. Use a different name for each connection. Enter API keys only at the hidden prompt. For a local server, enter its loopback URL, such as `http://127.0.0.1:11434/v1`, and leave the key blank if it requires none. The two CLI choices use their own sign-ins.

| What you want | Command |
| --- | --- |
| Try one worker for one turn | `@fast explain this error` |
| Use one named model for ordinary prompts | `/model @builder` |
| Pick a worker for one task | `@auto implement pagination` |
| Enable routing for ordinary prompts | `/agent auto` |
| See which worker would handle a task | `/route implement pagination` |
| Compare independent answers | `/summon @fast @review check this diff` |
| Inspect roles, limits and observed speed | `/pool list` |
| Change a model on the same API account | `/pool @fast model=EXACT_ID` |
| Save a session-only worker | `/pool save @fast` |
| Save the current routing setup | `/default auto` |
| Remove one model and its saved pool key | `/disconnect @fast` |

**Follow a task across workers.** Solo remains the default. After `/agent auto`, try these prompts with the pool above.

| Prompt | Expected behavior |
| --- | --- |
| `keep going` | Continue with the last worker that answered successfully, if it has capacity. |
| `did you test it?` or `what changed?` | Ask the same worker for an update. A routing decision alone never runs tests, applies a patch or deploys code. |
| `review what you just built` | Prefer a separate reviewer. It can see the selected files, pending diff and recorded check status. |
| `address that feedback` | Return to the previous builder if it has room. TotemCLI shares topic labels such as tests or boundaries and asks for a concrete fix or regression example. The reviewer's text stays private. Quote a specific finding yourself if needed. |
| `/route keep going` | Preview the choice and reason without starting a worker or changing who owns the task. |
| `/context` | Inspect recent assignments, selected files and estimated room for each named worker. |

Short follow-ups use local wording rules. “Run the tests” stays with the current worker. “How do I run the tests?” goes through normal routing. Use `/route` to preview an ambiguous request or `@name` to choose a worker.

Auto resolves clear follow-ups locally, even with an external router. It uses the last eight active workers' task types, selected files and short user instructions (up to 1 KiB each) to recognize a return to earlier work. An earlier assignment can go back to its own worker. Named sessions retain this state. Use `/clear chat` to reset it. One-off `@name` and `@auto` requests leave the current owner in place.

**How Auto decides.** With a pool, only pool members are eligible. Auto checks the estimated request size and reported capacity, then weighs task fit, related work, cost, observed latency and remaining calls. Local routing needs no model request. When configured, an external router such as Totem Router 8B can choose among the eligible aliases on other prompts, including previews. It receives the new prompt, public capabilities and short labels such as `current owner`, `related files` or `low context`. These labels exclude earlier messages, filenames and account details. A router call can incur usage.

```text
/pool @fast role=fast cost=10 context=32000 limit=50
/pool @builder role=build cost=60 context=128000
/pool @review role=review
/pool @fast limit=off
```

- Roles are `fast`, `build`, `review`, `general` and `local`. Names like `fast`, `builder` and `review` infer their roles automatically. A pool alias can replace a built-in specialty. `@codex`, `@claude` and `@auto` keep their existing meanings.
- Cost is a relative preference from 0 to 100, with 50 as the default. A lower value favors that worker. Declare each model's window in tokens with `context=`. TotemCLI estimates three bytes per token plus 512 tokens of headroom. It counts JSON escapes and rechecks the assembled text before spending a pool call, including on retries. The worker gets its own estimate on text requests. Unknown windows stay unknown. At about 85% projected use, Auto can move a continuation to another eligible worker or omit chat history to stay on the same one. Actual tokenization varies.
- The limit counts attempted model calls for this alias in this process, including retries and follow-up answers. Use `off` to clear a cost, context or call limit. TotemCLI also uses remaining request and token headers where available and gives rate-limited workers a one-minute cooldown. These are routing signals. They cannot establish your provider balance or enforce a billing cap.
- A named worker can receive your task, selected files, proposed changes and approved inputs. Auto keeps chat history on the same worker. A switch carries the goal, decisions and recent instruction without the earlier transcript. One automatic retry can use another pool member on a recognized usage or context limit. `/backup off` disables the retry. Explicit `@name` prompts stay pinned.
- Saving stores model settings in `~/.totemcode/model-pool` and scopes an OS credential to the alias and full endpoint. Declining keeps the model in memory. Save the pool members before persisting Auto. A named checkpoint is bound to its model pool, so set up the pool before starting that checkpoint. A changed roster invalidates earlier routing preferences and checkpoints.
- For scripts, save the profiles first and run `totemcli --model @fast "explain this"`, `totemcli --route "review this"` or `totemcli --agent auto --backup auto "implement the feature"`. Scripts use automatic retries only when requested.

### Use tools from Codex or Claude Code

1. Press `/` and choose **MCP**. TotemCLI lists servers from your personal settings without starting them.
2. Choose a server and confirm the connection. For a Codex server that needs your existing login, choose **Use Codex sign-in…**. Connect only to servers you trust. A local server runs with your account permissions.
3. Ask your question in chat, or choose `/tools` to browse the server. Selecting a tool shows its input schema and fills a draft. Enter the arguments as a JSON object, press Enter and review the call. Enter alone at the approval question declines it.
4. Use `/mcp off` to disconnect. A connection lasts for this process. Switching API accounts or clearing the session also disconnects it.

For example, if you have a server named `docs` with a `search` tool, you can use these commands.

```text
/mcp codex:docs
/tools search
/mcp call search {"query":"retry policy"}
/mcp off
```

**Direct calls** show the result locally and use no model. **Chat** shares a bounded tool catalog with the selected worker, including a CLI or API worker. The approval prompt shows the server, tool, arguments and which worker would receive the result. Approving sends the arguments to the server, then up to 32 KB of text or structured output to that worker for one follow-up answer. The tool exchange stays out of TotemCLI history and checkpoints. A server or provider can have its own retention policy. Never include credentials in chat or tool arguments.

One server can be connected at a time. Tool-enabled chat uses one worker and one approved call per turn. A usage limit can move the initial request and tool catalog to a backup. Once you approve a call, its result stays with the named worker and cannot trigger another handoff. Parallel workers, edits, checks and image turns have no MCP access. Use `use my computer to …` for direct desktop tasks. After an interruption or connection failure, check the operation before reconnecting. A remote call may have completed.

- `/mcp list` prints names for direct entry. Use `/mcp claude:docs` to distinguish a Claude server from one with the same name in Codex.
- Discovery reads owner-controlled `~/.codex/config.toml` and `~/.claude.json`, including Claude's personal entries for the current directory. It respects `CODEX_HOME` and `CLAUDE_CONFIG_DIR`. Project-supplied `.mcp.json` files are ignored.
- Direct connections support stdio and Streamable HTTP, including configured static headers and Codex bearer-token environment variables. HTTP requires HTTPS or loopback and follows no redirects. A stdio process gets a minimal environment plus configured variables.
- `/mcp native codex:docs` uses the installed Codex app server in an ephemeral read-only thread for Codex-managed credentials. It needs a version supporting MCP tool calls. Codex may load its managed settings. TotemCLI never reads its OAuth tokens. Claude-only sign-ins, built-in tools and private plugins without a configured MCP server remain in their native clients.

### Choose a model

Run `/model`, select **Codex CLI** or **Claude Code**, then pick a version or **Enter exact model ID**. The picker reads Codex's personal config and visible entries in its local model cache only when requested. Claude offers aliases including Sonnet, Opus and Haiku. Availability depends on the signed-in account. Use `/model codex default` or `/model claude default` to remove a pin.

```text
/model claude sonnet
/model codex YOUR_MODEL_ID
/default
```

The last command saves both choices, with Codex active in this example. Direct mentions, named team members and automatic CLI backups use those choices. Custom profiles and pool aliases retain their own IDs.

If a surprising model appears, check `/status` for the selection source. A shell override (`TOTEMCLI_MODEL` or legacy `TOTEMCODE_MODEL`) takes precedence over a saved preference. Use `/default clear` to forget a saved default. Fresh installs never pick an arbitrary server model. Only `/models` or an explicit connection browses a server. No model weights or hosted router access ship with the CLI.

- Select `codex` or `codex:MODEL_ID` for an ephemeral, read-only request in a private temporary directory. The terminal shows the current stage and displays the final reply when Codex reports a completed turn. Cleanup runs in the background. Tool requests still require a clean exit. A standalone greeting in an empty chat uses shorter instructions and skips skill descriptions. It still calls your selected model. The CLI uses low reasoning effort and a five-minute deadline. Requests use your account and may incur charges.
- Select `cli:claude` or `cli:claude:sonnet` to use your installed Claude Code account. TotemCLI requests restricted safe mode, no tools, no MCP servers and no session persistence. This requires a Claude Code version with these options. Managed organization policies still apply. Requests are buffered with a five-minute deadline and may incur charges. For compatibility, `--model claude` in a shell still means an HTTP model. Use `--model cli:claude:sonnet` for the installed CLI.
- For an OpenAI-compatible server, set `TOTEMCLI_BASE_URL` to the API root including `/v1` and `TOTEMCLI_MODEL` to its model ID. The default endpoint is local Ollama at `http://127.0.0.1:11434/v1`. Use `/models` to list HTTP models and `/model NAME` to switch. Supply `TOTEMCLI_API_KEY` through a secret manager if needed and explicitly set the base URL. Use HTTPS outside loopback. HTTP chat supports streaming, with a five-minute read timeout and a 30-minute request limit.
- Use `/default` to save the active setup, or `/default codex` to select and save an installed CLI directly. `/default clear` removes it. The preference is local and applies to new interactive sessions on the same endpoint. A saved agent, backup or routing policy also requires the same router and profiles. Explicit model flags, environment model settings and resumes take precedence.

### Switch workers and manage context

You can choose who answers in plain English.

| What you type | What happens |
| --- | --- |
| `i wanna talk to claude` | Selects Claude Code for this chat. The switch runs locally. Your next message goes to Claude. |
| `ask codex to review the selected file` | Sends one request to Codex with the selected inputs and any pinned goal. The next message still goes to Claude. |
| `switch back to codex and explain the test` | Selects Codex and sends the question in the same turn. |
| `can we switch to claude?` | Switches locally and leaves the next prompt ready for Claude. |
| `ask both Claude and Codex to review this file` | Sends the selected inputs to both workers for one turn. |
| `have Codex and Claude work together to fix the add function` | With a file selected, Codex proposes the edit and Claude reviews it. TotemCLI runs configured checks and respects your write setting. |
| `Have Claude and Codex been used in this chat?` | Keeps your current chat settings. Mentioning providers in a question does not assign them work. |
| `talk to @builder` | Selects a configured agent or pool alias. Typing `@builder` alone also works. |

Switches use the compact context described below. They override Auto for this chat and leave saved defaults alone. A one-off request uses the same fresh context as `@name TASK`. If the name is missing from `/agents`, TotemCLI stops locally. The built-in names `Claude` and `Codex` use the installed CLIs unless you supply a custom roster.

Natural switches work on a single interactive line. Pasted requests need a separate Enter. Check the prompt footer for the recipient before sending. For an unclear switch like `switch to claud`, TotemCLI asks you to choose an agent locally. Type `@claude` to switch, or use `/agents` to see available names.

Questions like “Can I use Claude to review code without signing in?” follow the current chat’s normal routing and backup policy. The provider you mention receives no special assignment. Use `/backup off` with a fixed model to keep requests on one account.

| Command | Effect |
| --- | --- |
| `/agent solo` | Send ordinary requests straight to the active model. This is the starting mode. |
| `/agent review` | Use a named specialist by default. `/agents` shows available names. |
| `/agent auto` | Route ordinary requests. `/fallback solo` permits a direct worker on an explicit abstention. |
| `/backup` | See the current backup. Use `/backup auto` to enable automatic selection and reset the list of exhausted accounts, or `/backup off` to disable switching. |
| `/backup cli:claude` | Specify a particular backup for a usage or context limit. |
| `/backup @spare` | Prefer a pool alias you connected when the current worker reaches its limit. |
| `/context` | Show recent workers, estimated room, chat usage and retained decisions. Choose `lean` (1 exchange, 8 KB), `balanced` (6, 64 KB) or `deep` (24, 160 KB). These are chat budgets in bytes. |
| `/compact` | Trim to the lean budget once. Keep the goal, decisions, recent instruction and selected files. If the newest exchange is too long, keep excerpts from its start and end. |
| `/switch MODEL` | Carry that compact context to a new model. `/model MODEL` changes models with a fresh conversation. |
| `/default` | Save this combination, including an explicit Solo fallback. Use `--agent`, `--context` and `--backup` for a single run. |

Outside the model pool, on a recognized usage or rate limit, automatic backup retries the request **once** with the other installed CLI. For HTTP models it uses the first different HTTP model in your `TOTEMCLI_AGENTS` file on the same endpoint. It never searches the server or moves an HTTP task to a CLI automatically. With no eligible alternative the request stops. Saved setups and resumed sessions retain their backup policy. Scripts require `--backup auto` or a specific backup to enable switching.

The backup can receive your task, current diff, selected files, visible checks, repair feedback, goal, decisions and latest instruction. The raw chat transcript, private profile instructions, guards and images stay out of the handoff. After a successful switch, the new model stays active for the session. Automatic selection skips the exhausted account on later turns. Saved defaults stay unchanged. A fixed default profile hands off to Solo.

An explicit `@name` request, named builder and reviewer, two-worker comparison, image turn, desktop request or fixed specialist outside the model pool stays on its chosen worker. An unnamed build and review can share one automatic switch. If the reviewer hits a usage limit, the replacement reviews the existing diff. Authentication errors, interrupted replies, timeouts and router errors never trigger a switch. In automatic mode a context overflow with history can trigger one shorter retry on the same model.

### Keyboard and images

- **Ctrl+C twice within two seconds** exits. At the prompt, the first press keeps the draft and attachments. Editing cancels the exit request. During work the first press stops the turn immediately, including all local worker process groups on Unix. A second press exits from the returned prompt. Remote work may continue and incur charges. Use `/quit` for an immediate exit.
- **Esc twice** clears the entire draft and its attachments. **Tab** completes commands, names and file paths. **↑** and **↓** recall local input. A leading space omits an entry from keyboard history. Named sessions can still retain the conversation.
- **Ctrl+S on Mac** opens the macOS screenshot selector. Drag over the area you want to share or press Esc to cancel. macOS may ask for Screen Recording access for your terminal. The selection appears in your draft, leaving the clipboard alone.
- **Ctrl+V** inserts a copied image at the cursor. On Mac, use **Control+Shift+Command+4** to copy a screenshot first. On Linux install `wl-paste` or `xclip`. To use an existing PNG or JPEG, drop it onto an empty prompt and press Enter. `/paste` and `/image PATH` still work.
- Type your question and press **Enter** to send. Enter on an image alone keeps the draft open. **Backspace** just after a label removes that image. You can attach four images totaling up to 8 MiB.
- Images go to a single selected worker for this task, including any repair retry. Choose a vision-capable model. The Codex adapter uses temporary files, Claude Code receives a structured input message and HTTP workers receive image URLs containing the image data. Attachments are omitted from history, checkpoints, router requests and automatic handoffs. The model’s text response can still describe the image.

Type `?` for keyboard shortcuts or `@` to browse agents. Keep typing to filter names and press **Tab** to complete one. Press **Enter** on `?` or `@` alone for the full list. These menus stay local.

When there’s room, the welcome screen centers the Totem mark above the prompt. It opens with a spin, then shuffles through six animations while the draft is empty. Each ends in the original pose. Typing stops the motion immediately. Send your first message or `/edit` and the dots scatter as the request starts. The effect ends as soon as the reply arrives. Short windows and long drafts can leave too little room for the animation. Use `TOTEMCLI_MOTION=off totemcli` for a still logo or `NO_COLOR=1 totemcli` for plain text.

In a color terminal on macOS or Linux with at least 32 columns and 16 rows, the input stays at the bottom while the model works. You can type a follow-up as the answer arrives. It stays local until you press **Enter** at the returned prompt. **Esc twice** clears it. Live agent controls still work during parallel runs. At the prompt, type `/` for commands or `@` for agents.

A green dot identifies the responding agent. Chat shows code blocks and inline code in green. In diff blocks, additions are green and deletions are red. A code example is only a suggestion. In **Ask first**, file edits have a separate approval prompt. Scroll up for earlier turns. Saved replies, pipes and plain output keep their original formatting.

### Desktop on macOS

Describe the result you want at the normal prompt. The active agent can choose the computer tool as part of its reply. There is no extra classification request. Both Codex CLI and Claude Code work through TotemCLI, with no global configuration changes.

```text
Find the budget spreadsheet in Finder.
Draft a one-line thank-you note in TextEdit.
How do I search in Finder?
```

The first two requests can use the desktop. The last asks for an explanation. The initial chat request uses your normal context, model and routing settings. The agent can suggest an app. TotemCLI checks that choice against your original request. If the app is inferred, files or a proposal are attached, or a different worker requests access, review the app before any controls are shared. You can also choose an app from a local list. Scripts, edits, repairs, traces and image turns do not dispatch computer tools from model replies.

With a source file open, name the app in your request, for example “inspect controls in Figma”. Keep its window visible. TotemCLI matches the name locally and asks before sharing controls. Press **Enter** to decline. If the matched third-party window changes while the agent is deciding, TotemCLI stops and asks you to retry.

To go directly to the desktop, say “use my computer to …” or type `/computer do TASK`. This skips the initial chat request. If you say “use my computer and do it for me”, you can edit your last chat request before pressing Enter. A direct request to open an app needs no model call.

TotemCLI can launch TextEdit, Calculator, Notes, Calendar, Reminders, Safari, Google Chrome, Finder, Mail and Messages in the background. Other apps need a visible window. Each desktop task stays in one window with one model. The model receives your task, available controls and previous steps. Control labels can contain private data. Once the desktop task starts, it skips the router, backup, chat transcript, project files and session journal. Each step can incur model usage.

TotemCLI checks the window before and after each action. Scrolling, menus, some navigation, requested text in an empty TextEdit document and literal searches in blank search fields can proceed automatically. Other actions show a preview. Type **y** to allow that step, or press **Enter** to stop. **Ctrl+C** stops further work. Completed actions stay in effect. A task stops on a changed target, repeated ineffective actions or after eight actions. Screenshots are manual. Apps with inaccessible controls may need your help.

Run `totemcli --computer doctor` to check Accessibility and Screen Recording without opening a permission dialog. Allow Accessibility for the terminal to inspect and operate controls. Screen Recording is only needed for a screenshot.

For manual control, start with a test window. A new desktop task or model switch clears the previous selection and any pending suggestion.

```text
/computer apps
/computer use TextEdit
/computer state
/computer ask Which control opens the format menu?
/computer cancel
/computer off
```

`/computer use APP` accepts an exact visible app name or PID and displays numbered controls. `/computer ask TASK` sends the app’s bounded accessibility view and your question to the active model in a separate request. It can return an answer or one proposed step. Review the target and text before `/computer run`. Cancel with `/computer cancel`. Each action requires a fresh view afterward. Direct commands like `/computer click N`, `/computer set N TEXT` and `/computer type N TEXT` execute immediately on a supported control. Use `/computer state` to refresh.

`/computer shot` captures only the chosen app’s front window and places the PNG in your draft. Inspect the window before sharing. Labels and pixels may contain private data. Desktop commands and control snapshots stay out of the chat journal. Secure fields are excluded from the accessibility view. The native adapter uses app controls without global pointer or keyboard events.

To expose one app to another local agent, start the stdio MCP server with `totemcli --computer mcp --app TextEdit`. The default tool list provides app identification and control inspection only. `--allow-images` authorizes window captures. **`--allow-actions` authorizes the connected client to operate that app without per-action confirmation.** Use this only with a trusted client. Each operation requires the current snapshot number and control index. Refresh with `get_app_state` after an action or a window change. No server starts during normal CLI use.

## Start with the task

For a focused repair, start with `/open` and `/test`. A normal question or Solo repair skips repository discovery, the router and other workers. When you need more context, choose a starting point.

| Starting point | Preview locally | Make a request |
| --- | --- | --- |
| A tracked regression in Git | `/plan fix parse_amount` | `/fix` rechecks the plan and works on one implementation file |
| A question about a call chain | `/open api.py` then `/trace` | `/trace Where does the default limit come from?` |
| A test covering several modules | `/test checks.py` then `/project` | Add any extra paths, then `/solve TASK` |

Use a fresh selection for each example. `/close` detaches files and checks and resets the conversation. Resolve a pending change first, or use `/clear chat` to keep the selection, notes and pending edits. Review the displayed scope before sending it. `/fix TASK` discovers and attempts the repair in one command. An ambiguous match stops before a model call.

```sh
"$TC" --plan "repair parse_amount"
"$TC" --model codex --fix "repair parse_amount"
"$TC" --model codex --file api.py --trace "Where does the default limit come from?"
"$TC" --model codex --project --test checks.py --add README.md --create threshold.py \
  "Add a low-stock alert and document the new API"
```

`/plan` uses tracked Python and Rust files, considers up to 128 test roots and reads up to 8 MiB. `/trace` and `/project` follow simple static Python imports and Rust module declarations up to 16 files or 96 KiB. Inside Git, automatic discovery uses tracked paths. Outside Git, tracing follows eligible files under the current directory. Dynamic imports, custom module layouts and package dependencies can require manual selection. `/trace` shares the linked files for that question only. `/project` selects implementation files for editing. Checks and files already selected with `/with` stay read-only. For large Python import chains, forwarding modules can stay read-only to fit the eight-file edit limit. Plans flag matching untracked dependencies for explicit selection.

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

In a color terminal, green and red backgrounds span each added or removed row, including wrapped lines. The gutter shows line numbers and explicit plus and minus signs. Surrounding code uses syntax colors for common file types. Interactive repairs show the last eight lines of visible test output. Private guard output stays separate. Set `NO_COLOR=1` or pipe the output for a plain unified diff.

The original file stays unchanged. With redirected output, progress goes to stderr and the proposed unified diff goes to stdout. Use `--check --file maths.py --test checks.py` for a local test without calling a model. Add up to six supporting files with repeated `--with PATH` flags.

For interactive review in your own project, start `"$TC" --model codex` in its root. Use your project's relative paths.

```text
/permissions ask
/open maths.py
/test checks.py
/solve Fix addition for positive and negative numbers
/diff
/apply
/check
```

If the check imports a local helper, use `/with helpers.py` after `/test`. You can add up to six supporting files. List them with `/status` and remove them with `/with clear`. Selecting a new test clears the previous helpers and guards. Review the list before running `/solve`, which shares these files with the worker.

1. TotemCLI runs the original check. If it passes, the run stops before contacting a model. Missing modules, inactive checks and Python test syntax errors also stop the run. A failing assertion or syntax error in the implementation can start a repair.
2. The selected model receives the task, selected source, check, supporting files and a short failure category. Raw test output stays local. It gets at most two attempts, including feedback on the first rejected edit or failing test.
3. Each attempt uses a fresh temporary copy. TotemCLI checks whether the source or test inputs changed after routing and before retrying. Only a passing proposal appears for review. Inspect the change for correctness beyond the supplied tests.
4. Answer `yes` to write or `no` to drop the proposal. You can also use `/apply` or `/discard`. TotemCLI rechecks the source, test and supporting files for changes before writing. Resolve a pending change before switching files. Switching to a different file clears the current checks.

For a failing Python file up to 1 KiB with one simple function, the worker can return just the function. TotemCLI keeps the original signature and checks the new body. If a visible test fails, the retry gets the signature, requirements and public checks without either failing implementation. A malformed reply falls back to an exact edit against the full file. Other files keep the usual edit format.

**Check scope.** The verifier uses macOS `sandbox-exec` with a clean environment, restricted file access, network disabled, a 30-second deadline and a 64 KiB limit per output stream. Use trusted projects and toolchains. The verifier runs proposed code, so review changes carefully.

| Entry point | What runs |
| --- | --- |
| `/test checks.py` | Executed assertions, synchronous zero-argument `test_*` functions and standard-library `unittest.TestCase` suites including inherited cases from helpers. Filters, skips and expected failures that leave incomplete evidence block acceptance. No site packages. |
| `/pytest tests/test_api.py` | One pytest file with the selected Python installation’s packages. Automatic plugins, conftest, project configuration and caches are disabled. Requires pytest installed for that interpreter. |
| `/test src/lib.rs` | A Rust test root built with `rustc --test`. Include its modules through `/project`, `/add` or `/with`. |
| `/test Cargo.toml` | A self-contained package compiled with `cargo test --offline --no-run --tests` and a private empty Cargo home. Run the resulting test binaries in a separate read-only sandbox. Select integration tests and an optional lockfile with `/with`. No registry downloads, build scripts or doctests. |

`--pytest PATH` replaces `--test PATH` in scripts. For Cargo, try `--project --test Cargo.toml --with tests/api.rs --check`. Only the selected files enter the sandbox. Check the reported counts. A green result covers these checks, and can still miss other bugs.

**What a pass means.** The local runner observed completed checks. Python uses a per-run completion value. Rust test counts must match the individual results. Code and checks still share a process, so treat results from untrusted code as evidence to review. Use a separate, trusted environment for unattended validation.

Add up to three independent `/guard PATH` or `--guard PATH` checks. Use standalone scripts or Rust test roots as guards. Each runs separately with the selected sources and helpers. TotemCLI keeps the guard contents and results out of worker prompts. A guard failure blocks acceptance. If only the guard fails at baseline, provide a visible regression for the worker.

## Change multiple files together

With no file selected, try `create a new file utils.py with a clamp function`. Naming one new Python or Rust implementation file works even outside Git. Its directory must exist. TotemCLI refuses to overwrite an existing path and checks it again before writing.

For a wider change, start with `/open` or `/project`. Use `/add PATH` for an existing file and `/create PATH` for a new file in an existing directory. Select at most eight editable paths. A new path must remain absent through review. All selected sources are sent to the worker on subsequent prompts. Use `/status` to see the selection or `/add clear` to return to the first file. Reopening the same primary file preserves chat, selection, tests and pending work. Opening a different primary source resets the additional selection. Test and helper files stay read-only.

```text
/permissions ask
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
/permissions ask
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

### Project memory

Ordinary interactive sessions carry short coding goals and decisions across restarts. Try `remember that public IDs must stay strings` or `/remember Keep ID formats stable`. These save a rule locally without a model call. `/memory` shows the current notes. `/memory clear` removes saved notes and clears active chat. `/memory off` does the same and disables saving until `/memory on`. If another terminal saved first, `/memory reload` discards your current chat and reloads the saved notes.

Notes live in private, unencrypted files under `~/.totemcode/memory`, outside the checkout. They are scoped to the Git root (or current directory), worker and configured providers. Versions of the same native CLI share notes. A fresh `/model` selection loads the destination’s notes. A compact handoff carries active context for the current session. Use `/memory reload` to start from the new worker's own notes. Automatic project memory stays off in your home directory, shell scripts and named checkpoints.

The first short coding request, such as “Build an inventory editor”, can become a saved goal even after a greeting. Subsequent tasks leave it in place until you change it with `/goal`. Ordinary chat transcripts, code attachments, test output and assistant replies are excluded. Keep secrets out of notes. A local filter excludes common credential patterns and multiline text, but it cannot recognize every secret. Remembered text can be sent with later requests. For a full transcript and pending patch recovery, start a named session.

### Named checkpoints

```sh
"$TC" --model codex --session parser
"$TC" --resume parser --diff
"$TC" --resume parser
```

Use the first command once. After exiting, the second prints a pending patch, if any. The third restores the session in the same working directory with the same provider endpoints and agent profiles. A lock prevents concurrent use. After a crash, TotemCLI restores the last checkpoint without replaying a request or reapplying a change. There is no background worker or mid-response continuation.

Run `totemcli --sessions` standalone to list saved sessions, newest first, one tab-separated line per session: name, working directory, model, age, pending proposal and whether a live process holds its lock. It never modifies, resumes or deletes a session. Inside the CLI, `/sessions` prints the same list as a table. Exit 0 happens only when the state directory is absent (or lists fine); an unreadable home or a state directory with unsafe permissions fails with an error instead. Unreadable, symlinked or non-regular `*.json` entries are skipped with a note on stderr (or below the table interactively). Control characters in a saved root or model are shown as spaces, and the interactive table truncates long fields. Sessions saved by older versions show `-` for the working directory.

`/memory` shows your session goal, recent instruction and active decisions. The first ordinary chat request can supply a temporary goal. The latest instruction follows into repairs even when chat rolls off. Both are limited to 4,096 characters. `/goal TEXT` pins a requirement for all selected workers, including other models.

TotemCLI also recognizes short user directives such as “Always preserve leading zeros” and shows a turn number when it remembers one. This is a local wording heuristic and can miss or misclassify rules. Inspect with `/memory`. Use `/decision TEXT` to add a rule, `/replace 7 TEXT` to revise decision 7 or `/forget 7` to remove it. Changing a rule removes its original matching exchange. Your pinned goal is independent. Use `/clear chat` to clear the transcript and recent instruction while keeping notes, selected files and pending edits. The list holds 16 rules of up to 512 bytes each. Decisions carry over during `/switch` and automatic handoffs. `/goal clear` also removes saved project notes for the active worker. `/close` and `/clear` reset the current conversation. If there are saved project notes, these commands pause them until `/memory reload` or your next session.

Full checkpoint storage is opt-in. The private `~/.totemcode/NAME.json` checkpoint contains local plaintext, including chat, goals, decisions, selected paths, model, fallback preference, team and any pending proposal with its original source and verification inputs. A reviewed change can also save the reviewer and their approval reason, or a paused review with its task and diff. Keep it private. `/close` clears the conversation, attachment, tests and proposal. `/clear` also resets the team to solo.

### Interrupted multi-file writes

If a write stops partway through, start in the same directory and run `totemcli --recover` to see each file's state. Review the original proposal with `totemcli --recover diff`. These commands work offline without a model or named session. Inside the CLI, use `/recover` and `/recover diff`.

| Action | Result |
| --- | --- |
| `--recover finish` | Writes the remaining changes if the original checks, helpers and untouched inputs still match. |
| `--recover undo` | Restores only files that still match the applied version. |
| `--recover keep` | Leaves the project as it is and removes the recovery copy. Use this after reviewing any manual edits. |

Finish and undo stop on conflicting edits. Undo removes a file created by this patch only if its contents still match. A new apply is blocked until recovery is resolved. Recovery never reruns the model.

## Ask for a feature or a fix

In a Git checkout on macOS, name one tracked Python or Rust implementation file. A direct request uses one worker by default. Ask for a second opinion to include an independent reviewer.

```text
❯ /permissions ask
❯ can u add a multiply function to maths.py and have someone else double check it too
❯ what did the reviewer say?
❯ show me the diff
❯ yes
❯ add a square function to maths.py that uses multiply
```

TotemCLI looks for a linked check when selecting a file, or uses the files and checks you already selected. Selected inputs can accompany future prompts. Questions and planning stay in chat. Pasted edit requests require a second Enter.

- When a check fails first, the proposed change must make it pass. Configured private guards must pass too.
- When checks already pass, TotemCLI runs them again on the proposal and flags the coverage gap. Existing checks may miss the new behavior.
- With no attached check or linked test, a directly selected source can get an **untested** proposal. An ambiguous scope, broken runner or failed guard stops the operation. The regression commands `/solve`, `/fix` and `/swarm TASK` still require a failing check.

## Fix a bug with a swarm

On macOS, open TotemCLI in a Git checkout with a failing regression test. Plan with one worker and ask for a second opinion when you're ready.

```text
❯ working on pickup.py. should we let people book until closing?
❯ let's do 7 minutes. exactly 7 is fine. sold out always wins. keep the signature.
❯ ok go ahead and have someone else double check it too
```

The first two prompts stay Solo. Starting a message with “working on pickup.py” or “look at pickup.py” can include that file in read-only chat with the current model. This requires one eligible tracked Python or Rust source up to 32 KiB, no selected file and no named agent. The file is reread for follow-ups. Its contents are excluded from backup payloads and named requests while it is only a discussion file. Answers may refer to the code. Use `/clear` to reset the conversation.

You can also start directly with “ok can u fix pickup.py with a swarm”. To choose different providers, say “use a swarm with Codex and Claude to fix pickup.py. Allow bookings at least 7 minutes before closing unless sold out.” Give named providers the full requirement in the request or a pinned goal.

1. TotemCLI finds the tracked implementation and a matching check or uses your existing selection.
2. A builder proposes a patch. The CLI runs available checks in isolation, including any private guards. A failed guard blocks the handoff.
3. A separate reviewer sees the task, selected files, visible checks and proposed diff. Same-model roles get the goal, remembered decisions and latest instruction. Explicitly named providers get no prior chat or private guards.
4. If the reviewer identifies a concrete defect, an unnamed builder with an unused attempt can revise once. The new patch must pass the checks and another review. A repeated change or final rejection leaves nothing to accept. A reviewed repair can use two builder calls and two review calls, plus any retries you request. Each can incur charges. Claude Code reviews require `--json-schema` support and can use up to two CLI turns per review.

Short changes appear in full. For a folded preview, type **show the diff**. In **Ask first**, answer **yes** or **no** directly after the diff. You can also ask questions first, then say **apply it** or **discard it**. TotemCLI checks for stale files before writing. A bare yes after other chat stays in chat.

Ask **who's working on what?** during a run or **what did the reviewer say?** afterward. The CLI answers from the most recent group without contacting a model. For simultaneous advice, try “can u have two agents check that in parallel, one on logic and one on edge cases”. A reviewer who needs the tested code waits for the builder.

If the reviewer is unavailable, returns an invalid verdict or hits a limit that no backup resolves, the diff stays paused. Say **show the diff**, **retry review** or **discard it**. A retry checks the original files and test inputs, then sends the same diff for review without running the builder again. Named reviewers stay pinned. A successful retry always asks before writing, even in Auto edits. A named session remembers paused reviews and the last approval reason across restarts. Resume with `totemcli --resume NAME` and ask **what did the reviewer say?** for the saved answer.

**Optional automatic review.** Choose it in `/settings` or use `/swarm auto` for this session. A direct fix or repair request naming a single source and describing coordinated work, a regression or edge cases can trigger local verification and a second worker. Questions and simple requests remain Solo. Use `/swarm off` to go back to review on request. Automatic review resets on `/clear` or restart. Pasted requests to start extra workers require another Enter.

## Summon agents for one task

Use a direct request at the start of a message. With both CLIs installed, you can give Codex and Claude different assignments in a single turn.

```text
❯ /summon @codex implement pagination | @claude review cursor edge cases

  ● Codex
  │ Fetch one extra row to check for another page.

  ● Claude
  │ Test an empty result and a last page with exactly the page size.
```

The live line shows which agents are still working. Each answer appears under its own name. When the same model takes both roles, look for `@builder` and `@reviewer`. Use `/jobs` to see worker numbers, assignments and timing. Numbers follow the original assignment order even when the second agent finishes first.

Type the command **inside TotemCLI**. The separator ` | @` starts a new assignment only in an explicit `/summon` request. Each named worker gets its own task text. They share the selected files, pending diff and any pinned goal. This is an advice request. Use `/edit` with a shared task for proposed changes.

| While agents work | What happens |
| --- | --- |
| `/jobs` | Show the last group, its assignments, files, providers, status and elapsed times. |
| `/jobs 2` or `/jobs @claude` | Inspect one assignment and a preview of its answer, proposed diff or error. |
| `/stop 2` or `/stop @claude` | Stop waiting for one worker while the others continue. |
| Ctrl+C | Interrupt the whole group locally. Remote providers may keep processing a request. |

Live controls run in an interactive terminal with a readable input device. Ordinary text submitted during group work returns as an editable draft. Press Enter after the run to send it. File actions and other slash commands wait for the normal prompt and are never queued. The list stays available after the run until the next group or a reset. `/jobs clear` removes the list from memory without changing a proposal or chat history. A named checkpoint does not save this view. `/agents` lists available profiles.

For the same task on two workers, try a direct request or name the accounts.

```text
summon agents to review the parser
ok summon an agent for this task to work in parallel
spawn three subagents to check compatibility and test coverage
summon agents in Claude and Codex to review this diff
@claude summon agents to explain the failure
/summon @codex @claude review this change
/summon @rust @review look for regressions
/edit summon agents to fix the parser
/solve summon agents in Codex and Claude to fix the failing test
```

TotemCLI launches independent workers in parallel using the existing CLI or API adapters. A generic request uses two workers on the selected model, one focused on implementation and one on review. Ask for up to four to add testing and maintainability. A bare `/summon` explains the defaults and leaves a draft open for your task. Ordinary messages stay on your previous settings. With automatic routing enabled, an unnamed request routes once before starting workers.

“An agent in parallel” requests a lead and a helper. In Solo, “this task” can reuse your last user instruction. A pinned goal or selected files can also supply context. With no suitable task, the composer asks for one before any worker starts. A terminal that supports bracketed paste leaves pasted agent requests in the editor for a second Enter. Press Esc twice to clear them.

Naming providers sends your task and selected inputs to each named account. Every worker may incur usage. Each response appears under its worker’s name as it arrives. A failed worker is reported separately. No extra synthesis or backup call runs. Generic same-model chat keeps the answers together as one exchange. Explicitly named workers get fresh chat context and can see pinned goals. Images and desktop control stay with one worker. Text in an attached file, reply, history or piped prompt cannot launch a group.

For `/edit`, matching proposals follow your edit permissions. Different results require `/pick NAME` and explicit approval. Choose **Ask first** to run `/check pending` on an untested proposal before writing. For `/solve`, use exactly two workers with a selected source and test. Both run through the normal verifier with up to two attempts each. Use `/team solo` first if you already have a standing team. Matching successful repairs follow your edit permissions.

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

Use `/route Fix a Rust compiler error` or `"$TC" --model codex --route "Fix a Rust compiler error"` to ask the router without launching a worker. The command-line form prints JSON with `agentId`, `abstained` and `route_ms`. A preview may make one routing call. To try the example profile file, run the following from the repo root.

```sh
TOTEMCLI_AGENTS="$PWD/examples/agents.json" "$TC" --model codex
```

For your own profiles, set `TOTEMCLI_AGENTS` to the path of an owner-controlled JSON file outside your repo. Replace the model IDs with available ones. Each profile can use the configured HTTP server, `codex` or `cli:claude`.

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
- `/route TASK` shows a selection without launching the specialist. `@auto TASK` and `/solve @auto TASK` use the selected specialist. With no pool or external router, your selected personal model chooses. [Named models](#route-between-providers) use local ranking when the router URL is unset. The default Solo setting skips routing.
- `/team rust,reviewer` or `--team rust,reviewer` starts two independent repairs with one possible retry each. This can cost up to four worker calls. A pinned agent and a team cannot be combined.
- `/race python,review` or `--race python,review` waits up to 600 ms after the first pass for another result. A slower request may continue remotely and incur charges. Use `/team solo` to reset either mode.
- Matching passing diffs or a single pass against a rejected patch can advance to review. Different passing patches, missing challengers and worker errors produce no automatic winner. Scripts exit unsuccessfully with no patch on stdout. In a terminal, review the alternatives with `/pick NAME` or add an independent `/guard PATH` and rerun. Agreement with the original implementation carries no weight.
- Optional [Totem Router 8B](https://github.com/brandontautuan/totem-router) configuration accepts a server origin, e.g. `http://127.0.0.1:8162`, or a full `/v1/route` or `/v1/chat/completions` endpoint as `TOTEMCLI_ROUTER_URL`. Chat defaults to model ID `totem-router-8b` and accepts `TOTEMCLI_ROUTER_MODEL`. Supply an optional bearer through `TOTEMCLI_ROUTER_KEY`. By default, abstention stops dispatch. Use `--fallback-solo` or `/fallback solo` to make one direct worker selection on explicit abstention. This can incur additional charges. `/fallback off` restores the default. Routing errors and unknown IDs always stop dispatch. `/route` only previews the decision. The model and serving infrastructure are separate from this repository.

### Private AWS connector

If you already have an owner-controlled `~/.local/share/totemcode/connect.sh`, start with `--aws` or the [example launcher](examples/totemcli-aws). The first `/route` or `@auto` request opens the connection. Subsequent routes reuse it until exit or disconnection. Startup, local commands and Solo work require no AWS connection.

The executable connector should open its own loopback tunnel, set the router URL and credentials for its child, invoke `"$@"` with stdin and stdout reserved for that child, and clean up on exit. Use the native loopback route endpoint. Keep the connector and account configuration outside the repository. No infrastructure is provisioned by the launcher.

## Data and limits

Opening a file selects it for future requests. Your provider receives the task, selected source files and any proposed diff on chat turns. Balanced chat retains up to six previous exchanges within 64,000 bytes. An explicit named chat request starts with fresh history. A default agent on the same model uses session context. Routing sends the task and candidate descriptions, including shared context. Files, conversation history and private profile instructions are excluded from the routing payload. Keep sensitive data out of prompts, files, test output and descriptions. Path exclusions cannot detect every secret.

Each proposal can replace one unambiguous span per selected file. Choose up to eight UTF-8 files, each up to 128 KiB. A new file requires the entire new contents. Applying stages every replacement first and preserves permission bits. Symbolic links and hard-linked write targets are excluded. Keep backups for special metadata.

**Multi-file writes have a crash window.** Each file replacement is atomic. If a later replacement fails, TotemCLI tries to roll back earlier files whose contents still match its own edits. Concurrent edits during the final rename can still race.

When two or more files change, TotemCLI saves a temporary plaintext record in `~/.totemcode/apply-*.txn`, including original and proposed contents, paths and hashes of unchanged inputs. This also applies to unnamed runs. The private directory must be outside your project. The record is removed on success, complete rollback or explicit recovery. An empty lock file can remain. After a hard stop, follow [the recovery steps](#interrupted-multi-file-writes).

## Development

New here? [Find a first issue](https://github.com/brandontautuan/totemcli/contribute) or [start with a small change](CONTRIBUTING.md#your-first-contribution). You can run the local tests without an API key or a GPU. See the [contributors](CONTRIBUTORS.md) and [community guidelines](CODE_OF_CONDUCT.md).

For repeatable CLI timings, router accuracy and a three-way comparison with direct Codex, see the [testing guide](docs/testing.md). Run `make check` for local checks with synthetic fixtures. The [contribution guide](CONTRIBUTING.md) covers setup, platform requirements and submitting a change. The [roadmap](docs/roadmap.md) tracks the limits of the current verifier and the methodology for the optional live benchmark.
