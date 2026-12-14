# TotemCode CLI contributors

| Contributor | Work |
| --- | --- |
| [@brandontautuan](https://github.com/brandontautuan) | Creator and maintainer of TotemCode CLI |

To be credited here, add a row with your preferred name or GitHub handle and a short description of your contribution. Code, tests, documentation, design and reproducible bug reports all count. Only include contact information you want to share.

## Making a change

1. Start a branch from `main`. Run `cargo build --locked` at the repository root.
2. Keep ordinary prompts on the selected model. Let users choose when to route, run two profiles or apply a patch.
3. Add a focused regression check for changed behavior. Use synthetic files and the loopback server in [tests/terminal.py](tests/terminal.py) for model interactions.
4. Open a pull request with the problem, the change, how you tested it and any platform limits. Include a short terminal transcript for user-facing changes.

## Running checks

Use current stable Rust with rustfmt and Clippy, Git and Python 3. Run from the repository root.

```sh
cargo fmt --check
cargo build --locked
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
python3 tests/terminal.py -v
cargo build --locked --release
TC_BUILD=release python3 tests/terminal.py -v
python3 tests/latency.py -n 30 target/release/totemcode
```

The terminal suite uses a pseudo-terminal and a local HTTP fixture. It does not contact a model provider or require an API key. Isolated repair tests require macOS with `sandbox-exec` and the Xcode command line tools. The [live benchmark](docs/testing.md) is separate and can incur charges.

## Protecting user data

Keep real prompts, session files, personal profiles, credentials, model weights and generated output out of commits and bug reports. Replace any sensitive data in examples with synthetic values. A report about a security issue should go directly to the maintainer without posting private details in an issue.

See the [MIT license](LICENSE) for this repository.
