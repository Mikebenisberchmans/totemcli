# Contribute to TotemCLI

A bug report with a small, reproducible project is a great first contribution. Documentation, accessibility improvements, tests and code are all welcome.

## Your first contribution

- [Browse first issues](https://github.com/brandontautuan/totemcli/contribute) or pick a small improvement you noticed. You can send a typo fix, a clearer command example or a regression test directly.
- [Report a bug](https://github.com/brandontautuan/totemcli/issues/new?template=bug.yml) with a minimal example, or [suggest a feature](https://github.com/brandontautuan/totemcli/issues/new?template=feature.yml). For a larger change, start a discussion on an issue so others can help with the design.
- For a vulnerability, use the [private reporting process](SECURITY.md). Keep sensitive details out of issues and pull requests.

## Get started

[Fork TotemCLI](https://github.com/brandontautuan/totemcli/fork) into your account. On macOS or Linux, install [stable Rust](https://rustup.rs/) 1.95 or newer, Git, Make and Python 3.10 or newer. Replace `YOUR-USERNAME` with your GitHub username, then run these commands.

```sh
git clone https://github.com/YOUR-USERNAME/totemcli.git
cd totemcli
git switch -c improve-terminal-help
rustup component add rustfmt clippy
make check
```

The first build downloads locked dependencies. Tests use temporary files, loopback HTTP servers and fake CLI workers. You need no account, provider key, local model or AWS connection. For a quick preview, run `cargo run --quiet --locked --example welcome`.

| Goal | Command |
| --- | --- |
| Run one terminal test | `cargo build --locked && python3 tests/terminal.py -v -k same_file_reopen` |
| Run Rust tests | `cargo test --locked --all-targets` |
| Check a commit message | `python3 scripts/check-commit-message.py --title "Add terminal resize handling"` |
| Check formatting, Clippy and script syntax | `make lint` |
| Fail on rustdoc warnings, as CI does | `make doc` |
| Run ShellCheck on the shell scripts, as CI does | `make shellcheck` |
| Check your commit messages and the lint steps before you push | `make preflight` |
| Run the message and format checks on every commit | `make hooks` |
| Exercise optimized builds, interruptions and recovery | `make check-release` |
| Measure the local CLI without inference | `python3 tests/latency.py -n 30 target/release/totemcli` |

Linux covers portable behavior. Isolated verification requires macOS with the Xcode command line tools and `sandbox-exec`. For the optional pytest case, use a Python installation with pytest on PATH. CI installs the version in [.github/requirements.txt](.github/requirements.txt). Report skipped checks, including the timing-sensitive process kill test. See the [testing guide](docs/testing.md) before running paid comparisons.

## Where to work

- [Terminal](src/terminal.rs), [image attachments](src/images.rs) and the [welcome screen](src/lib.rs) handle interactive input. Keep the welcome monochrome and [colored change previews](src/workspace/render.rs) separate from plain script output.
- [Desktop controls](src/computer.rs) have their own app scope and review step. Test with a disposable app as described in the [testing guide](docs/testing.md).
- [Provider](src/provider.rs) and [native adapters](src/native.rs) handle dispatch. Keep extra workers and sharing across accounts under user control.
- [Repair](src/solve.rs), [verification](src/verify.rs) and [workspace](src/workspace.rs) enforce the review boundary. Models propose changes. Only the operator can authorize writes.
- [Terminal tests](tests/terminal.py) exercise the CLI through a real pseudo-terminal. Use small synthetic fixtures and add a regression for the behavior you change.

## Commit messages

Write the subject so a reader of `git log` can tell what changed. A pull request is squashed into one commit, so its title is what lands on `main`. The title is what CI enforces. Commits inside your branch only get a warning.

- Start with a capital letter (`Add terminal resize handling`) or a type prefix (`fix: handle empty input`, `feat(cli): add --quiet`). The types are feat, fix, docs, style, refactor, perf, test, build, ci, chore and revert.
- Use at least three words that say what changed. `wip`, `fix` and `update stuff` are rejected.
- Leave off a trailing `.`, `,`, `;`, `:`, `!` or `?`.
- Put a blank line between the subject and any body.
- Fold `fixup!`, `squash!` and `amend!` commits into their targets with `git rebase -i --autosquash` before you open the pull request.

There are no line-length limits. Merge commits and Dependabot commits are skipped. Check a message yourself with `python3 scripts/check-commit-message.py FILE`, or run `make preflight` to check every commit on your branch (against `origin/main`, or `make preflight BASE=upstream/main`) and then run `make lint`.

To check as you commit, run `make hooks`. It points `core.hooksPath` at `scripts/hooks`, which has a `commit-msg` hook for the message rules and a `pre-commit` hook for `cargo fmt --all --check` only. The hooks are optional and off by default. `git commit --no-verify` skips them, and `git config --unset core.hooksPath` removes them. The commit-msg hook lets `fixup!` commits through so `git commit --fixup` works. `make preflight` and CI ask you to autosquash them first.

## Submit a pull request

1. Review `git status --short` and `git diff`. Stage only the files you meant to change and read `git diff --cached` before committing.
2. Commit the change and run `git push -u origin HEAD` to push the branch to your fork.
3. Open a pull request from your fork into [`brandontautuan/totemcli` on `main`](https://github.com/brandontautuan/totemcli/compare). Fill in the template and link the relevant issue if there is one. A draft is welcome if you want early feedback.
4. Follow the checks on the pull request. Push follow-up commits to the same branch to address review comments or failing checks.

Keep changes focused. Include the problem, test evidence and platform limits. For a terminal change, show a sanitized before and after at typical and narrow widths. For performance changes, report the comparison build and sample count. Add your preferred credit to [CONTRIBUTORS.md](CONTRIBUTORS.md) if you like.

CI runs on pushes and pull requests with read-only repository access. It checks Linux, the optimized macOS build, `cargo check` on the oldest supported Rust (the `rust-version` in `Cargo.toml`), rustdoc warnings, ShellCheck, workflow syntax and the locked dependencies. On a pull request it also checks the title, which must follow the [commit message rules](#commit-messages), and warns about commits that break them. Because the pull request is squashed, only the title blocks a merge. Keep live providers, account data, credentials and generated benchmark artifacts out of Git. Follow the [security policy](SECURITY.md) and [community guidelines](CODE_OF_CONDUCT.md).
