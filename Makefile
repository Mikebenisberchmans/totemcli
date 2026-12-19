.PHONY: check lint test check-release install preflight hooks doc shellcheck

# Branch point for the commit message check. Override it, for example: make preflight BASE=upstream/main
BASE ?= origin/main

# Shell scripts that CI runs through ShellCheck. List files, not npm/*, which also holds a README and JSON.
SHELL_SCRIPTS = examples/totemcli-aws npm/run npm/pack.sh npm/smoke.sh $(wildcard scripts/hooks/*)

# The normal contributor path uses local fixtures and never starts a real worker.
check: lint test

lint:
	cargo fmt --all --check
	cargo clippy --locked --all-targets -- -D warnings
	python3 -m compileall -q src tests scripts
	bash -n examples/totemcli-aws

# Optional, before you push: check the commits on your branch, then the fast lint steps.
preflight:
	python3 scripts/check-commit-message.py --range $(BASE)..HEAD
	$(MAKE) lint

# Optional: run scripts/hooks on commit (message check and cargo fmt). Skip once with git commit --no-verify.
hooks:
	@current=$$(git config --local --get core.hooksPath || true); \
	if [ -n "$$current" ] && [ "$$current" != scripts/hooks ]; then \
		echo "core.hooksPath is already set to $$current; leaving it alone." >&2; exit 1; \
	fi; \
	git config core.hooksPath scripts/hooks && echo "Hooks enabled. Undo with: git config --unset core.hooksPath"

test:
	python3 tests/commit_message.py
	cargo test --locked --all-targets
	cargo build --locked
	TC_BUILD=debug python3 tests/terminal.py -v

# Optional, and run by CI: rustdoc warnings fail, and so do ShellCheck findings (install shellcheck first).
doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps

shellcheck:
	shellcheck $(SHELL_SCRIPTS)

check-release:
	cargo test --locked --release --all-targets
	cargo build --locked --release
	./target/release/totemcli --version
	./target/release/totemcli --help > /dev/null
	TC_BUILD=release TC_SLOW_TESTS=1 python3 tests/terminal.py -v
	python3 tests/latency.py -n 1 target/release/totemcli

install:
	cargo install --locked --path .
