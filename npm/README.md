# TotemCLI

Use Codex, Claude Code and your own models from one terminal. Review a proposed diff, run checks or ask another agent for a second opinion.

## Start in a project

    npx totemcli@latest

For a permanent install, run `npm install --global totemcli` and start with `totemcli` or `totem`. The package contains the native Rust binaries for macOS and Linux on Apple Silicon, Intel and 64-bit ARM. No Rust installation, postinstall script or model download is required.

- **Control writes.** Interactive edits write workspace files by default, including untested edits when no checks are selected. Press **Shift+Tab** or use `/permissions ask` to review each diff first. Use `/default` to save your choice. Desktop and MCP controls stay separate.
- **Choose a model.** Run /model, pick Codex or Claude Code and select a version. Or use /model claude sonnet or /model codex followed by an exact ID. Run /default to save your settings.
- **Bring an API.** Use /connect for the hidden key prompt. /models lists the configured server. The default server address is local. You choose a model before any server chat.
- **Route by context.** Solo is the default. Connect workers with `/connect codex @builder` and `/connect claude @review`, then select `/agent auto`. Try “review what you just built” and “address that feedback”. Use `/context` to see the current worker and `/route keep going` to preview the next turn.
- **Remember project decisions.** Use /remember followed by a rule. /memory shows project notes. /memory off clears saved notes and turns off persistence for the current project and worker.
- **Control sharing.** Fresh interactive sessions can use the other installed coding CLI when a usage limit is reached. A switch can share the task, selected files, pending diff, goals, decisions and latest instruction with that provider and incur charges. Use `/backup off` and `/default` to disable automatic retries. Pick a fixed model to stay with one provider.
- **Get updates.** An interactive session highlights new releases in green. Use `/update` for instructions, or run `npm install -g totemcli@latest` in your shell. Set `TOTEMCLI_NO_UPDATE_CHECK=1` to skip the background npm metadata request.

Use your own accounts. No hosted router, credentials or weights are included. Some features, including isolated verification and desktop control, require macOS.

[Full guide](https://github.com/brandontautuan/totemcli#readme) · [MIT license](https://github.com/brandontautuan/totemcli/blob/main/LICENSE)
