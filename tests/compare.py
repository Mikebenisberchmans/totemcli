"""Opt-in, billable coding smoke comparison using only synthetic files, with no router."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


CLI = Path(__file__).resolve().parents[1] / "target/debug/totemcode"
CASES = [
    (
        "median",
        "Compute the median of a nonempty sequence without mutating the input.",
        "def solve(values):\n    values.sort()\n    return values[len(values)//2]\n",
        "assert solve([4, 1, 2, 9]) == 3",
        "v=[8,3,7]\nassert solve(v)==7 and v==[8,3,7]\nassert solve((0,-1)) == -0.5",
    ),
    (
        "ranges",
        "Merge overlapping half-open intervals, keeping adjacent ones separate. Return sorted tuples.",
        "def solve(ranges):\n    out=[]\n    for a,b in ranges:\n        if out and a <= out[-1][1]:\n            out[-1]=(out[-1][0],b)\n        else:\n            out.append((a,b))\n    return out\n",
        "assert solve([(0,2),(2,4)])==[(0,2),(2,4)]",
        "assert solve([(6,7),(1,9),(2,3),(0,2),(9,11)])==[(0,9),(9,11)]\nassert solve([])==[]",
    ),
    (
        "csv",
        "Parse exactly one CSV record, respecting quoted commas, embedded newlines, trailing empty fields and escaped quotes.",
        "def solve(record):\n    return record.strip().split(',')\n",
        "assert solve('x,\"y,z\"')==['x','y,z']",
        "assert solve('\"a\\nb\",\"two\"\"quotes\",')==['a\\nb','two\"quotes','']",
    ),
    (
        "rotate",
        "Rotate a list right by k, including negative and oversized integers. Return a new list.",
        "def solve(xs,k):\n    return xs[k:]+xs[:k]\n",
        "assert solve([1,2,3],1)==[3,1,2]",
        "assert solve([1,2,3],-4)==[2,3,1]\nx=[]\nassert solve(x,4)==[] and solve(x,4) is not x",
    ),
    (
        "flatten",
        "Flatten nested lists in left-to-right order without recursion. Keep all other items intact.",
        "def solve(xs):\n    return [v for x in xs for v in x]\n",
        "assert solve([[1,[2]],3])==[1,2,3]",
        "v=['abc',(1,2),None]\nfor _ in range(2000): v=[v]\nassert solve(v)==['abc',(1,2),None]",
    ),
    (
        "counts",
        "Return the first unique character of a string or None. Aim for linear time.",
        "def solve(text):\n    return next(iter(set(text)))\n",
        "assert solve('aa') is None",
        "assert solve('') is None\nassert solve('zz💧aab')=='💧'\nassert solve('cab')=='c'",
    ),
]


def run(case, kind):
    name, goal, source, visible, hidden = case
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        code, checks = root / "solution.py", root / "checks.py"
        code.write_text(source)
        tests = "from solution import solve\n" + visible + "\n"
        checks.write_text(tests)
        env = {k: v for k, v in os.environ.items() if not k.startswith("TOTEMCODE_")}

        def call(args, text="", limit=90):
            return subprocess.run(
                args,
                cwd=root,
                env=env,
                input=text,
                text=True,
                capture_output=True,
                timeout=limit,
            )

        flags = ["--file", code.name, "--test", checks.name]
        assert call([CLI, "--check", *flags]).returncode != 0
        start = time.monotonic()
        if kind == "totemcode":
            result = call([CLI, "--model", "codex", "--solve", *flags, goal])
            if result.returncode == 0:
                assert code.read_text() == source
                result = call(["git", "apply", "-"], result.stdout)
        else:
            result = call(
                [
                    "codex",
                    "exec",
                    "--ephemeral",
                    "--ignore-user-config",
                    "--skip-git-repo-check",
                    "--sandbox",
                    "workspace-write",
                    "-c",
                    'model_reasoning_effort="low"',
                    "-c",
                    'web_search="disabled"',
                    "-c",
                    "features.multi_agent=false",
                    "-c",
                    "features.multi_agent_v2=false",
                    "-c",
                    "features.hooks=false",
                    "-c",
                    "features.apps=false",
                    "-c",
                    "features.plugins=false",
                    "-",
                ],
                f"Fix solution.py in this temporary directory. {goal} "
                "Run python3 checks.py to verify. Do not modify checks.py. "
                "Use only these two files. Do not use network, git or other agents.",
            )
        seconds = time.monotonic() - start
        valid = (
            result.returncode == 0
            and code.is_file()
            and not code.is_symlink()
            and not checks.is_symlink()
            and checks.read_text() == tests
            and code.read_text() != source
        )
        if valid:
            checks.write_text(tests + hidden + "\n")
            valid = call([CLI, "--check", *flags]).returncode == 0
        return dict(case=name, harness=kind, passed=valid, seconds=round(seconds, 2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--live",
        action="store_true",
        required=True,
        help="Use the installed Codex login for 12 live tasks",
    )
    parser.parse_args()
    for i, case in enumerate(CASES):
        for kind in ("totemcode", "codex")[:: 1 if i % 2 == 0 else -1]:
            try:
                print(json.dumps(run(case, kind)), flush=True)
            except subprocess.TimeoutExpired:
                print(
                    json.dumps(
                        dict(case=case[0], harness=kind, passed=False, seconds=90)
                    ),
                    flush=True,
                )
