"""Run one multi-module Rust repair with Codex. No external router."""

import argparse
from pathlib import Path
import tempfile
import time

from compare import CLI, call, emit, environment


TASK = (
    "Repair both clock functions, preserving their signatures. Parse M:SS as u32 "
    "seconds. Minutes have one or more ASCII digits. Seconds have exactly two ASCII "
    "digits from 00 to 59. Reject overflow and invalid input. Render with unpadded "
    "minutes and two-digit seconds. Use the existing SECONDS_PER_MINUTE constant."
)
PARSE = "src/clock/parse.rs"
RENDER = "src/clock/render.rs"
PROJECT = {
    "Cargo.toml": '[package]\nname="clock"\nversion="0.1.0"\nedition="2021"\n',
    "src/lib.rs": "pub mod clock;\n#[cfg(test)] mod tests;\n",
    "src/clock/mod.rs": "pub mod parse;\npub mod render;\npub const SECONDS_PER_MINUTE: u32 = 60;\n",
    PARSE: """use super::SECONDS_PER_MINUTE;
pub fn parse(input: &str) -> Option<u32> {
    let (m, s) = input.split_once(':')?;
    Some(m.parse::<u32>().ok()? * SECONDS_PER_MINUTE + s.parse::<u32>().ok()?)
}
""",
    RENDER: """use super::SECONDS_PER_MINUTE;
pub fn render(seconds: u32) -> String {
    format!("{}:{}", seconds / SECONDS_PER_MINUTE, seconds % SECONDS_PER_MINUTE)
}
""",
    "src/tests.rs": """use crate::clock::{parse::parse, render::render};
#[test] fn valid() { assert_eq!(parse("12:34"), Some(754)); }
#[test] fn invalid() { assert_eq!(parse("2:60"), None); }
#[test] fn canonical() { assert_eq!(render(61), "1:01"); }
""",
}
HELD_OUT = """use crate::clock::{parse::parse, render::render};
#[test] fn boundaries() {
    assert_eq!(parse("0001:00"), Some(60));
    assert_eq!(render(u32::MAX), "71582788:15");
    assert_eq!(render(0), "0:00");
    for input in ["71582788:16", "99999999999:00", "", ":00", " 1:00", "1:2", "1:001",
                  "+2:03", "0:+1", "1:02:03", "0:０１", "1:03 "] {
        assert_eq!(parse(input), None, "{input}");
    }
}
#[test] fn round_trip() {
    for seconds in (0..10000).chain([35999, 86400, u32::MAX]) {
        assert_eq!(parse(&render(seconds)), Some(seconds));
    }
}
"""


def exercise(cli, root, env, worker):
    for path, body in PROJECT.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(body)
    args = [
        cli,
        "--file",
        PARSE,
        "--add",
        RENDER,
        "--test",
        "src/lib.rs",
        "--with",
        "src/clock/mod.rs",
        "--with",
        "src/tests.rs",
    ]
    start = time.perf_counter()
    result = call([*args, "--model", worker, "--solve", TASK], root, env)
    elapsed = time.perf_counter() - start
    if result.returncode or "reproduced · original failed" not in result.stderr:
        raise RuntimeError("Could not reproduce and solve the Rust regression")
    if any((root / p).read_text() != body for p, body in PROJECT.items()):
        raise RuntimeError("A project file changed before review")
    for flags in (["--check"], []):
        if call(["git", "apply", *flags, "-"], root, env, result.stdout).returncode:
            raise RuntimeError("Invalid proposed patch")
    for path, body in PROJECT.items():
        if ((root / path).read_text() != body) != (path in (PARSE, RENDER)):
            raise RuntimeError("Expected edits to precisely the two clock modules")
    # The worker never sees this file. Only execute proposals in the CLI sandbox.
    (root / "src/hidden.rs").write_text(HELD_OUT)
    with (root / "src/lib.rs").open("a") as lib:
        lib.write("#[cfg(test)] mod hidden;\n")
    grade = call([*args, "--with", "src/hidden.rs", "--check"], root, env)
    if grade.returncode:
        raise RuntimeError("Held-out Rust checks failed")
    return dict(
        case="rust-clock",
        passed=True,
        attempts=result.stderr.count(" · attempt "),
        solve_seconds=round(elapsed, 3),
        changed=2,
        round_trips=10003,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--live", required=True, action="store_true", help="Allow paid model calls"
    )
    parser.add_argument("--cli", type=Path, default=CLI)
    options = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        emit(exercise(options.cli.resolve(), Path(folder), environment(False), "codex"))
