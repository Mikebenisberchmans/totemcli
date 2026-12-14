"""Opt-in, billable CLI comparison on synthetic tasks. See docs/testing.md."""

import argparse
import json
import os
from pathlib import Path
import re
import signal
from statistics import median
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / "target/release/totemcli"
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


def environment(routed):
    # Never inherit personal profiles, worker endpoints or router keys in control runs.
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("TOTEMCLI_", "TOTEMCODE_", "AWS_"))
    }
    if routed:
        prefix = "TOTEMCLI_" if "TOTEMCLI_ROUTER_URL" in os.environ else "TOTEMCODE_"
        for key in ("ROUTER_URL", "ROUTER_KEY", "ROUTER_MODEL"):
            if prefix + key in os.environ:
                env["TOTEMCLI_" + key] = os.environ[prefix + key]
        if not env.get("TOTEMCLI_ROUTER_URL", "").strip():
            raise ValueError("Set TOTEMCLI_ROUTER_URL for a routed run.")
    return env


def call(args, root, env, text="", limit=90):
    with subprocess.Popen(
        args,
        cwd=root,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    ) as proc:
        try:
            out, err = proc.communicate(text, timeout=limit)
        except (subprocess.TimeoutExpired, KeyboardInterrupt):
            try:
                # Let TotemCLI cancel its native workers in their own groups.
                os.killpg(proc.pid, signal.SIGINT)
                proc.communicate(timeout=2)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            except ProcessLookupError:
                pass
            proc.communicate()
            raise
        return subprocess.CompletedProcess(args, proc.returncode, out, err)


def route_only(cli):
    rows = []
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        profiles = root / "profiles.json"
        env = environment(True)
        env["TOTEMCLI_AGENTS"] = str(profiles)
        for line in (ROOT / "eval/router-cases.jsonl").read_text().splitlines():
            item = json.loads(line)
            if item["kind"] != "specialist":
                continue
            profiles.write_text(
                json.dumps([dict(a, model="unused") for a in item["candidates"]])
            )
            row = dict(case=item["key"], harness="router-only", passed=False)
            answer = call([cli, "--route", item["task"]], root, env)
            if answer.returncode:
                row["error"] = "route failed"
            else:
                result = json.loads(answer.stdout)
                choice = result["agentId"] or "NONE"
                row.update(
                    selected=choice,
                    route_ms=round(result["route_ms"], 3),
                    passed=choice in item["ok"],
                )
            rows.append(row)
            emit(row)
    pairs = {}
    for row in rows:
        pairs.setdefault(row["case"].rsplit("/", 1)[0], []).append(row.get("selected"))
    stable = sum(
        len(ids) == 2 and ids[0] is not None and ids[0] == ids[1]
        for ids in pairs.values()
    )
    emit(
        dict(
            summary="router-only",
            passed=sum(row["passed"] for row in rows),
            total=len(rows),
            stable_pairs=stable,
            pairs=len(pairs),
            median_route_ms=middle(rows, "route_ms"),
        )
    )


def native(model):
    args = [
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
    ]
    for feature in (
        "multi_agent",
        "multi_agent_v2",
        "hooks",
        "apps",
        "plugins",
        "memories",
    ):
        args.extend(["-c", f"features.{feature}=false"])
    if model:
        args.extend(["--model", model])
    return [*args, "-"]


def run(case, kind, cli, model):
    name, goal, source, visible, hidden = case
    routed = kind == "routed"
    task = "Fix solution.py. " + goal
    row = dict(case=name, harness=kind, passed=False)
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        code, checks = root / "solution.py", root / "checks.py"
        code.write_text(source)
        tests = "from solution import solve\n" + visible + "\n"
        checks.write_text(tests)
        clean = environment(False)
        flags = ["--file", code.name, "--test", checks.name]
        check = [cli, "--check", *flags]
        baseline = call(check, root, clean)
        if baseline.returncode == 0 or "Failed checks.py" not in baseline.stderr:
            raise RuntimeError(
                f"Expected a runnable, failing regression in {name}. Check the macOS verifier."
            )
        env = environment(routed)
        worker = "codex:" + model if model else "codex"
        start = time.perf_counter()
        try:
            if kind == "codex":
                result = call(
                    native(model),
                    root,
                    env,
                    f"{task} Run python3 checks.py to verify. Do not modify checks.py. "
                    "Use only these two files. Do not use network, git or other agents.",
                )
            else:
                prefix = {"routed": "@auto ", "specialist": "@python "}.get(kind, "")
                team = (
                    [f"--{kind}", "python,review"] if kind in ("team", "race") else []
                )
                result = call(
                    [cli, "--model", worker, *team, "--solve", *flags, prefix + task],
                    root,
                    env,
                )
                row["attempts"] = result.stderr.count(" · attempt ")
                if "Model unavailable for this account" in result.stderr:
                    row["error"] = "unsupported model"
                if team:
                    winner = re.search(r"^  selected @(\w+) · ", result.stderr, re.M)
                    row["selected"] = winner[1] if winner else None
                if routed:
                    route = re.search(
                        r"^  route · ([a-zA-Z0-9_-]+) · ([0-9.]+) ms$",
                        result.stderr,
                        re.M,
                    )
                    if route:
                        row.update(selected=route[1], route_ms=float(route[2]))
                        row["matched_role"] = route[1] == "python"
                    else:
                        row["error"] = "route failed"
                if not result.returncode:
                    if code.read_text() != source:
                        raise RuntimeError("Solver modified the source before approval")
                    result = call(["git", "apply", "-"], root, clean, result.stdout)
        except subprocess.TimeoutExpired:
            row["error"] = "timeout"
            return row
        finally:
            row["seconds"] = round(time.perf_counter() - start, 4)

        if result.returncode:
            row.setdefault(
                "error",
                (
                    "abstained"
                    if row.get("selected") == "abstained"
                    else "worker or patch failed"
                ),
            )
        elif (
            not code.is_file()
            or code.is_symlink()
            or not checks.is_file()
            or checks.is_symlink()
            or checks.read_text() != tests
            or code.read_text() == source
        ):
            row["error"] = "invalid workspace or no change"
        else:
            # Grade in a fresh directory. Never put hidden tests in the worker's cwd.
            with tempfile.TemporaryDirectory() as grade:
                (Path(grade) / code.name).write_text(code.read_text())
                (Path(grade) / checks.name).write_text(tests + hidden + "\n")
                row["passed"] = call(check, grade, clean).returncode == 0
                if not row["passed"]:
                    row["error"] = "regression"
        return row


def emit(row):
    print(json.dumps(row), flush=True)


def middle(rows, field):
    values = [r[field] for r in rows if field in r]
    return round(median(values), 4) if values else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--live",
        action="store_true",
        required=True,
        help="Allow live model calls and possible charges",
    )
    parser.add_argument(
        "--cli", type=Path, default=CLI, help="Path to a built TotemCLI binary"
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--delegation",
        action="store_true",
        help="Compare solo, pinned Python, team and race modes without a router",
    )
    mode.add_argument(
        "--router",
        action="store_true",
        help="Add a third arm with the configured external router",
    )
    mode.add_argument(
        "--routing-only",
        action="store_true",
        help="Score 12 routing decisions, without workers",
    )
    parser.add_argument("--case", choices=[case[0] for case in CASES])
    parser.add_argument(
        "--model", help="Codex model ID for every worker, including direct Codex"
    )
    parser.add_argument("--rounds", type=int, default=1)
    opts = parser.parse_args()
    cli = opts.cli.resolve()
    if not cli.is_file():
        parser.error("Build TotemCLI first with cargo build --release --locked.")
    if opts.rounds < 1:
        parser.error("Use at least one round.")
    try:
        environment(opts.router or opts.routing_only)
    except ValueError as exc:
        parser.error(str(exc))
    if opts.routing_only:
        if opts.case or opts.model or opts.rounds != 1:
            parser.error("Use --routing-only on its own with --live.")
        route_only(cli)
        return
    if sys.platform != "darwin":
        parser.error("End-to-end grading requires the macOS verifier.")
    # Exercise the router before incurring any control runs, then rotate order.
    arms = (
        ["totemcli", "specialist", "team", "race"]
        if opts.delegation
        else (["routed"] if opts.router else []) + ["totemcli", "codex"]
    )
    results = {arm: [] for arm in arms}
    cases = [case for case in CASES if not opts.case or case[0] == opts.case]
    for rep in range(opts.rounds):
        for i, case in enumerate(cases):
            offset = (i + rep) % len(arms)
            for arm in arms[offset:] + arms[:offset]:
                row = run(case, arm, cli, opts.model)
                row["round"] = rep + 1
                results[arm].append(row)
                emit(row)
                if row.get("error") == "unsupported model":
                    raise SystemExit(
                        "Unsupported worker model. Pin an available ID with --model before repeating this comparison."
                    )
                if arm == "routed" and "selected" not in row:
                    raise SystemExit(
                        "Missing router decision. Check --route before spending more worker calls."
                    )
    for arm, rows in results.items():
        passed = [row for row in rows if row["passed"]]
        emit(
            dict(
                summary=arm,
                passed=len(passed),
                total=len(rows),
                median_seconds=middle(rows, "seconds"),
                median_pass_seconds=middle(passed, "seconds"),
                median_route_ms=middle(rows, "route_ms"),
                attempts=(
                    sum(r["attempts"] for r in rows)
                    if all("attempts" in r for r in rows)
                    else None
                ),
                regressions=sum(r.get("error") == "regression" for r in rows),
                wrong_role=sum(r.get("matched_role") is False for r in rows),
            )
        )
    if any(not row["passed"] for rows in results.values() for row in rows):
        raise SystemExit("One or more workflows failed. See the JSON results above.")


if __name__ == "__main__":
    main()
