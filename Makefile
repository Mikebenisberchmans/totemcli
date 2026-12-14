.PHONY: check lint test check-release

# The normal contributor path uses local fixtures and never starts a real worker.
check: lint test

lint:
	cargo fmt --all --check
	cargo clippy --locked --all-targets -- -D warnings
	python3 -m compileall -q src tests
	bash -n examples/totemcode-aws

test:
	cargo test --locked --all-targets
	cargo build --locked
	TC_BUILD=debug python3 tests/terminal.py -v

check-release:
	cargo test --locked --release --all-targets
	cargo build --locked --release
	./target/release/totemcode --version
	./target/release/totemcode --help > /dev/null
	TC_BUILD=release TC_SLOW_TESTS=1 python3 tests/terminal.py -v
