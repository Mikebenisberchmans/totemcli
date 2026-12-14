"""Use only Python's standard library and loopback HTTP. Set TC_BUILD=release to test optimized code."""

import hashlib
import json
import os
import pty
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import project


CLI = (
    Path(__file__).resolve().parents[1]
    / "target"
    / ("release" if os.environ.get("TC_BUILD") == "release" else "debug")
    / "totemcode"
)


class Endpoint(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, data, mime="application/json"):
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.end_headers()
        self.wfile.write(data.encode())

    def do_GET(self):
        self.server.calls.append((self.path, None))
        self.reply(json.dumps({"data": [{"id": "local-model"}, {"id": "codex:skip"}]}))

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body))
        if hasattr(self.server, "change_file"):
            self.server.change_file.write_text("# changed by the user\n")
        if hasattr(self.server, "reject"):
            self.send_error(self.server.reject)
            return
        if self.path == "/v1/route":
            choice = self.server.choice
            if choice is None:
                choice = dict(agentId=body["candidates"][0]["id"], abstained=False)
            self.reply(json.dumps(choice))
            return
        if hasattr(self.server, "edits"):
            result = json.dumps({"edits": self.server.edits.pop(0)})
            self.reply(json.dumps({"choices": [{"message": {"content": result}}]}))
            return
        if (
            body["model"] == "totem-router-8b"
            or not body["stream"]
            and "agentId" in body["messages"][0]["content"]
        ):
            result = json.dumps({"agentId": "rust", "reason": "Rust specialist"})
        elif not body["stream"]:
            if hasattr(self.server, "pair") and len(self.server.calls) <= 2:
                self.server.pair.wait(timeout=3)
            if body["model"] == "stall":
                self.server.waiting.set()
                self.server.release.wait(8)
                return
            if body["model"] == "fail":
                self.send_error(503)
                return
            wrong = (
                body["model"] == "wrong"
                or getattr(self.server, "retry", False)
                and len(self.server.calls) == 1
            )
            result = json.dumps(
                {
                    "before": "left - right",
                    "after": "left * right" if wrong else "left + right",
                }
            )
        else:
            if "hold stream" in body["messages"][-1]["content"]:
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(b': loading\n\ndata: {"choices":[]}\n\n')
                self.server.waiting.set()
                if self.server.first_token.wait(20):
                    self.wfile.write(
                        b'data: {"choices":[{"delta":{"content":"partial-text"}}]}\n\n'
                    )
                    self.server.release.wait(8)
                return
            if "slow call" in body["messages"][-1]["content"]:
                self.server.waiting.set()
                self.server.release.wait(5)
                return
            if body["model"] in ["fragmented", "incomplete", "length"]:
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                line = 'data: {"choices":[{"delta":{"content":"✓"}}]}\r\n\r\n'.encode()
                boundary = line.index(b"\xe2") + 1
                self.wfile.write(line[:boundary])
                time.sleep(0.02)
                self.wfile.write(line[boundary:])
                if body["model"] == "incomplete":
                    return
                reason = "length" if body["model"] == "length" else "stop"
                self.wfile.write(
                    (
                        "data: "
                        + json.dumps({"choices": [{"finish_reason": reason}]})
                        + "\n\n"
                    ).encode()
                )
                # The final event must not depend on a clean connection shutdown.
                self.server.release.wait(8)
                return
            self.reply(
                'data: {"choices":[{"delta":{"content":"ok "}}]}\n\n'
                'data: {"choices":[{"delta":{"content":"✓"}}]}\n\ndata: [DONE]\n\n',
                "text/event-stream",
            )
            return
        self.reply(json.dumps({"choices": [{"message": {"content": result}}]}))


class Terminal(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / "project"
        self.root.mkdir()
        self.file = self.root / "add.rs"
        self.original = (
            "fn add(left: i32, right: i32) -> i32 { left - right }\n"
            "#[test] fn adds() { assert_eq!(add(2, 3), 5); }\n"
        )
        self.file.write_text(self.original)
        profiles = self.root / "agents.json"
        profiles.write_text(
            json.dumps(
                [
                    {
                        "id": "rust",
                        "name": "Rust",
                        "capabilities": ["fix Rust"],
                        "model": "coder",
                        "instructions": "Keep this local to the worker.",
                    }
                ]
            )
        )
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Endpoint)
        self.server.calls = []
        self.server.waiting = threading.Event()
        self.server.release = threading.Event()
        self.server.choice = {
            "agentId": "rust",
            "abstained": False,
            "reason": "fixture",
        }
        threading.Thread(
            target=self.server.serve_forever, args=(0.02,), daemon=True
        ).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.addCleanup(self.server.release.set)
        url = f"http://127.0.0.1:{self.server.server_port}"
        self.env = dict(
            PATH=os.environ["PATH"],
            COLUMNS="80",
            TERM="xterm-256color",
            TOTEMCODE_BASE_URL=url + "/v1",
            TOTEMCODE_ROUTER_URL=url,
            TOTEMCODE_MODEL="personal",
            TOTEMCODE_AGENTS=str(profiles),
        )

    def run_cli(self, *args, success=True):
        proc = subprocess.run(
            [CLI, *args],
            cwd=self.root,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertEqual(proc.returncode == 0, success, proc.stderr)
        return proc.stdout

    def test_personal_model_router(self):
        del self.env["TOTEMCODE_ROUTER_URL"]
        self.run_cli("@auto help with Rust")
        self.assertEqual(
            [call[1]["model"] for call in self.server.calls], ["personal", "coder"]
        )

    def test_route_only_and_builtin_profiles(self):
        del self.env["TOTEMCODE_AGENTS"]
        result = json.loads(self.run_cli("--route", "fix Rust"))
        self.assertEqual(result["agentId"], "rust")
        self.assertFalse(result["abstained"])
        self.assertGreaterEqual(result["route_ms"], 0)
        self.server.choice = dict(agentId=None, abstained=True)
        result = json.loads(self.run_cli("--route", "abstain"))
        self.assertIsNone(result["agentId"])
        self.assertTrue(result["abstained"])
        self.run_cli("--file", "add.rs", "--route", "bad", success=False)
        self.assertEqual([c[0] for c in self.server.calls], ["/v1/route"] * 2)
        self.run_cli("--model", "another", "@rust explain")
        self.assertEqual(self.server.calls[-1][1]["model"], "another")

    def test_fragmented_stream_and_incomplete_reply(self):
        self.assertEqual(self.run_cli("--model", "fragmented", "answer"), "✓\n")
        for model in ["incomplete", "length"]:
            self.run_cli("--model", model, "answer", success=False)

    def test_first_token_is_visible_before_completion_and_cancel_drops_history(self):
        self.env["HOME"] = str(self.root.parent)
        self.server.first_token = threading.Event()
        master, proc, prompt = self.interactive("--session", "delayed")
        prompt()
        os.write(master, b"hold stream\r")

        def read_until(marker, seconds=3):
            output = bytearray()
            deadline = time.monotonic() + seconds
            while marker not in output:
                remaining = max(0, deadline - time.monotonic())
                self.assertTrue(select.select([master], [], [], remaining)[0], output)
                output.extend(os.read(master, 8192))

        read_until(b"working")
        self.assertTrue(self.server.waiting.wait(2))
        if os.environ.get("TC_SLOW_TESTS") == "1":
            read_until(b"Waiting for first token", 15)
        self.server.first_token.set()
        read_until(b"partial-text")
        proc.send_signal(signal.SIGINT)
        self.assertIn("Interrupted locally", prompt())
        self.assertEqual(len(self.server.calls), 1)
        self.assertIn("ok ✓", prompt("fresh task"))
        self.assertNotIn("partial-text", str(self.server.calls[-1]))
        self.assertNotIn("hold stream", str(self.server.calls[-1]))
        self.quit(master, proc)

    def test_rate_limit_and_aborted_stream_do_not_retry_or_save_partial_history(self):
        self.env["HOME"] = str(self.root.parent)
        self.server.reject = 429
        self.run_cli("@auto routed", success=False)
        self.run_cli("solo", success=False)
        self.assertEqual(
            [path for path, _ in self.server.calls],
            ["/v1/route", "/v1/chat/completions"],
        )
        del self.server.reject
        self.run_cli(
            "--session", "partial", "--model", "incomplete", "truncated", success=False
        )
        saved = json.loads(
            (self.root.parent / ".totemcode" / "partial.json").read_text()
        )
        self.assertEqual(saved["state"]["history"], [])
        self.assertEqual(saved["operation"], "idle")
        self.assertEqual(len(self.server.calls), 3)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_race_returns_verified_change_despite_stall_or_error(self):
        code = self.root / "maths.py"
        original = "def add(left,right): return left - right\n"
        code.write_text(original)
        (self.root / "checks.py").write_text(
            "from maths import add\nassert add(2,3)==5\n"
        )
        self.server.pair = threading.Barrier(2)
        for losing_model in ["stall", "fail"]:
            self.server.calls.clear()
            Path(self.env["TOTEMCODE_AGENTS"]).write_text(
                json.dumps(
                    [
                        dict(
                            id="one",
                            name="One",
                            model=losing_model,
                            capabilities=["Python"],
                        ),
                        dict(
                            id="two", name="Two", model="right", capabilities=["Python"]
                        ),
                    ]
                )
            )
            flags = [
                "--file",
                code.name,
                "--test",
                "checks.py",
                "--race",
                "one,two",
                "--solve",
            ]
            out = self.run_cli(*flags, "fix addition")
            self.assertIn("left + right", out)
            self.assertEqual(code.read_text(), original)
            self.assertEqual(len(self.server.calls), 2)
            self.assertTrue(self.server.waiting.is_set())
            self.assertFalse(self.server.release.is_set())
            self.run_cli(*flags, "--team", "two,one", "bad", success=False)

    def test_large_resume_reconciles_interrupted_apply_without_replay(self):
        self.env["HOME"] = str(self.root.parent)
        self.file.write_text("// padding\n" * 11000 + self.original)
        args = ["--session", "large", "--file", self.file.name, "--edit", "fix"]
        patch = self.run_cli(*args)
        self.assertEqual(self.run_cli("--resume", "large", "--diff"), patch)
        path = self.root.parent / ".totemcode" / "large.json"
        data = json.loads(path.read_text())
        self.assertEqual(data["operation"], "idle")
        data["operation"] = "apply"
        # Simulate a crash immediately after the atomic file replacement.
        path.write_text(json.dumps(data))
        self.file.write_text(data["state"]["proposal"]["revised"])
        before = self.file.stat()
        self.run_cli("--resume", "large", "--diff", success=False)
        self.assertEqual(self.file.stat().st_ino, before.st_ino)
        self.assertEqual(self.file.stat().st_mtime_ns, before.st_mtime_ns)
        recovered = json.loads(path.read_text())
        self.assertEqual(recovered["operation"], "idle")
        self.assertIsNone(recovered["state"]["proposal"])
        self.assertEqual(len(self.server.calls), 1)

    def test_resume_and_exclusive_lock_after_crash(self):
        self.env["HOME"] = str(self.root.parent)
        del self.env["TOTEMCODE_ROUTER_URL"]
        self.run_cli("--session", "memory", "first prompt")
        proc = subprocess.Popen(
            [CLI, "--resume", "memory", "slow call"],
            cwd=self.root,
            env=self.env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            self.assertTrue(self.server.waiting.wait(3))
            self.run_cli("--resume", "memory", "overlap", success=False)
        finally:
            proc.kill()
            proc.communicate(timeout=3)
        self.run_cli("--resume", "memory", "third prompt")
        self.assertEqual(len(self.server.calls), 3)
        turns = self.server.calls[-1][1]["messages"]
        self.assertEqual(turns[1]["content"], "first prompt")
        self.assertNotIn("slow call", str(turns))
        self.env["TOTEMCODE_BASE_URL"] += "/different"
        self.run_cli("--resume", "memory", "private", success=False)
        self.assertEqual(len(self.server.calls), 3)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_retry_pair_and_saved_diff(self):
        self.env["HOME"] = str(self.root.parent)
        del self.env["TOTEMCODE_ROUTER_URL"]
        code = self.root / "maths.py"
        code.write_text("def add(left,right): return left - right\n")
        checks = self.root / "test_maths.py"
        checks.write_text("from maths import add\nassert add(2,3)==5\n")
        flags = ["--file", code.name, "--test", checks.name]
        self.server.retry = True
        out = self.run_cli(*flags, "--session", "repair", "--solve", "fix addition")
        self.assertEqual(len(self.server.calls), 2)
        self.assertIn("retry", self.server.calls[1][1]["messages"][-1]["content"])
        self.assertIn("left + right", out)
        self.assertEqual(self.run_cli("--resume", "repair", "--diff"), out)
        state = self.root.parent / ".totemcode" / "repair.json"
        self.assertEqual(state.stat().st_mode & 0o777, 0o600)
        self.assertEqual(len(self.server.calls), 2)
        self.server.calls.clear()
        self.server.retry = False
        self.server.pair = threading.Barrier(2)
        profiles = Path(self.env["TOTEMCODE_AGENTS"])
        profiles.write_text(
            json.dumps(
                [
                    dict(id=id, name=id, model=model, capabilities=["fix code"])
                    for id, model in [("one", "wrong"), ("two", "right")]
                ]
            )
        )
        self.assertEqual(
            self.run_cli(*flags, "--team", "one,two", "--solve", "fix addition"), out
        )
        self.assertEqual(
            sorted(c[1]["model"] for c in self.server.calls),
            ["right", "wrong", "wrong"],
        )
        self.assertIn("left - right", code.read_text())
        code.write_text(code.read_text().replace("left - right", "left + right"))
        self.run_cli(*flags, "--solve", "no change", success=False)
        self.assertEqual(len(self.server.calls), 3)

    def test_solo_pins_and_router_transports(self):
        self.assertEqual(self.run_cli("answer me"), "ok ✓\n")
        self.run_cli("@rust review this")
        self.assertEqual(
            [c[1]["model"] for c in self.server.calls], ["personal", "coder"]
        )
        self.run_cli("--file", "add.rs", "@auto fix Rust")
        path, payload = self.server.calls[-2]
        self.assertEqual(path, "/v1/route")
        self.assertEqual(
            payload,
            {
                "kind": "specialist",
                "task": "fix Rust",
                "candidates": [
                    {"id": "rust", "name": "Rust", "capabilities": ["fix Rust"]}
                ],
            },
        )
        self.assertEqual(self.server.calls[-1][1]["model"], "coder")
        self.env["TOTEMCODE_ROUTER_URL"] += "/v1/chat/completions"
        self.run_cli("@auto fix Rust")
        request = self.server.calls[-2][1]
        self.assertEqual(request["model"], "totem-router-8b")
        self.assertEqual(json.loads(request["messages"][1]["content"]), payload)
        del self.env["TOTEMCODE_ROUTER_URL"]
        self.run_cli("@auto fix Rust")
        self.assertEqual(self.server.calls[-2][1]["model"], "personal")

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_broken_check_stops_before_routing_and_can_be_fixed(self):
        (self.root / "maths.py").write_text(
            "def add(left,right): return left - right\n"
        )
        checks = self.root / "checks.py"
        flags = ["--file", "maths.py", "--test", "checks.py", "--solve", "@auto repair"]
        checks.write_text("assert =\n")
        self.run_cli(*flags, success=False)
        (self.root / "checks.rs").write_text("mod missing;\n#[test] fn check() {}\n")
        self.run_cli(
            "--file",
            "add.rs",
            "--test",
            "checks.rs",
            "--solve",
            "@auto repair",
            success=False,
        )
        checks.write_text(
            "from expected import total\nfrom maths import add\nassert add(2,3)==total\n"
        )
        dep = self.root / "expected.py"
        dep.write_text("total=5\n")
        self.run_cli(*flags, success=False)
        self.assertEqual(self.server.calls, [])
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("Select /test", prompt("/with expected.py"))
        prompt("/open maths.py")
        prompt("/test checks.py")
        self.assertIn("/with PATH", prompt("/check"))
        self.assertIn("with · expected.py", prompt("/with expec\t"))
        self.assertIn("already attached", prompt("/with expected.py"))
        self.assertNotIn("with ·", prompt("/with clear"))
        prompt("/with expected.py")
        self.assertIn("left + right", prompt("/solve fix addition"))
        self.assertEqual(len(self.server.calls), 1)
        payload = json.loads(self.server.calls[0][1]["messages"][-1]["content"])
        self.assertEqual(
            [v["path"] for v in payload["checks"]], ["checks.py", "expected.py"]
        )
        self.assertIn("/apply or /discard", prompt("/with clear"))
        dep.write_text("total=6\n")
        self.assertIn("expected.py changed", prompt("/apply"))
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_modified_inputs_stop_dispatch_and_retries(self):
        code = self.root / "maths.py"
        checks = self.root / "checks.py"
        flags = ["--file", "maths.py", "--test", "checks.py", "--solve"]
        code.write_text("def add(left,right): return left - right\n")
        checks.write_text("from maths import add\nassert add(2,3)==5\n")
        self.server.change_file = checks
        self.run_cli(*flags, "@auto fix", success=False)
        self.assertEqual([c[0] for c in self.server.calls], ["/v1/route"])
        self.server.calls.clear()
        checks.write_text("from maths import add\nassert add(2,3)==5\n")
        self.server.change_file = code
        self.server.retry = True
        self.run_cli(*flags, "fix", success=False)
        self.assertEqual(len(self.server.calls), 1)
        self.assertEqual(code.read_text(), "# changed by the user\n")

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_check_pending_grades_preview_and_remembers_failure(self):
        self.env["HOME"] = str(self.root.parent)
        source = self.root / "maths.py"
        source.write_text("def add(left,right): return left - right\n")
        (self.root / "checks.py").write_text(
            "from maths import add\nassert add(2,3)==5\n"
        )
        self.server.retry = True
        master, proc, prompt = self.interactive(
            "--session", "pending", "--file", "maths.py"
        )
        prompt()
        self.assertIn("left * right", prompt("/edit fix"))
        self.assertIn("/check pending", prompt("/test checks.py"))
        self.assertIn("Pending diff failed", prompt("/check pending"))
        self.quit(master, proc)
        master, proc, prompt = self.interactive("--resume", "pending")
        self.assertIn("test failed", prompt())
        self.assertIn("pending test failed", prompt("/apply"))
        prompt("/discard")
        self.assertIn("left + right", prompt("/edit fix"))
        checks = self.root / "checks.py"
        original = checks.read_text()
        checks.write_text("import unittest\nunittest.main()\n")
        self.assertIn("No active unittest", prompt("/check pending"))
        self.assertIn("pending test failed", prompt("/apply"))
        checks.write_text(original)
        self.assertIn("Pending diff passed", prompt("/check pending"))
        self.assertIn("Failed checks.py", prompt("/check"))
        self.assertIn("left - right", source.read_text())
        self.assertIn("Passed checks.py", prompt("/apply"))
        self.assertIn("left + right", source.read_text())
        self.assertEqual(len(self.server.calls), 2)
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_multi_file_solve_verifies_combined_result_then_resumes_and_applies(self):
        self.env["HOME"] = str(self.root.parent)
        source = self.root / "maths.py"
        second = self.root / "scale.py"
        checks = self.root / "checks.py"
        source.write_text("def add(left,right): return left - right\n")
        second.write_text("factor=1\n")
        checks.write_text(
            "from maths import add\nfrom scale import factor\nassert add(2,3)==5\nassert factor==2\n"
        )
        first = dict(file=1, before="left - right", after="left + right")
        other = dict(file=2, before="factor=1", after="factor=2")
        # Attempt one only fixes the first file. Neither file may be written yet.
        self.server.edits = [[first], [other, first]]
        flags = ["--file", source.name, "--add", second.name, "--test", checks.name]
        out = self.run_cli(
            "--session", "bundle", *flags, "--solve", "@auto repair both"
        )
        self.assertIn("+++ b/maths.py", out)
        self.assertIn("+++ b/scale.py", out)
        self.assertIn("left - right", source.read_text())
        self.assertEqual(second.read_text(), "factor=1\n")
        self.assertEqual(len(self.server.calls), 3)
        self.assertNotIn("files", self.server.calls[0][1])
        payload = json.loads(self.server.calls[-1][1]["messages"][-1]["content"])
        self.assertIn("retry", payload)
        self.assertEqual(
            [(f["file"], f["path"]) for f in payload["files"]],
            [(1, "maths.py"), (2, "scale.py")],
        )
        self.assertEqual([f["path"] for f in payload["checks"]], ["checks.py"])
        subprocess.run(
            ["git", "apply", "--check", "-"],
            input=out,
            text=True,
            cwd=self.root,
            check=True,
        )
        self.assertEqual(self.run_cli("--resume", "bundle", "--diff"), out)
        master, proc, prompt = self.interactive("--resume", "bundle")
        self.assertIn("editable · scale.py", prompt())
        self.assertIn("/apply or /discard", prompt("/add clear"))
        second.write_text("factor=9\n")
        self.assertIn("scale.py changed", prompt("/apply"))
        self.assertIn("left - right", source.read_text())
        second.write_text("factor=1\n")
        self.assertIn("Applied", prompt("/apply"))
        self.assertIn("left + right", source.read_text())
        self.assertEqual(second.read_text(), "factor=2\n")
        self.assertIn("Passed", prompt("/check"))
        self.assertNotIn("editable ·", prompt("/add clear"))
        self.quit(master, proc)
        self.assertEqual(len(self.server.calls), 3)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_nested_rust_project_with_held_out_checks(self):
        self.server.edits = [
            [
                dict(
                    file=1,
                    before=project.PROJECT[project.PARSE],
                    after="""use super::SECONDS_PER_MINUTE;
pub fn parse(input: &str) -> Option<u32> {
    let (m, s) = input.split_once(':')?;
    if !m.bytes().chain(s.bytes()).all(|c| c.is_ascii_digit()) || s.len() != 2 { return None; }
    let seconds = s.parse::<u32>().ok()?;
    if seconds >= SECONDS_PER_MINUTE { return None; }
    m.parse::<u32>().ok()?.checked_mul(SECONDS_PER_MINUTE)?.checked_add(seconds)
}
""",
                ),
                dict(file=2, before="{}:{}", after="{}:{:02}"),
            ]
        ]
        row = project.exercise(CLI, self.root, self.env, "personal")
        self.assertEqual(row["attempts"], 1)
        self.assertEqual(len(self.server.calls), 1)
        self.assertNotIn("round_trip", str(self.server.calls[0]))

    def interrupted_apply(self):
        """The first rename completed, the second copy is still staged."""
        self.env["HOME"] = str(self.root.parent)
        private = self.root.parent / ".totemcode"
        private.mkdir(mode=0o700)
        project = hashlib.sha256(os.fsencode(self.root.resolve())).hexdigest()
        src = self.root / "src"
        src.mkdir()
        first, second = src / "a.py", src / "b.py"
        check = self.root / "checks.py"
        stage = src / ".totemcode-stage-fixture"
        first.write_text("new\n")
        second.write_text("old\n")
        stage.write_text("new\n")
        check.write_text("assert True\n")
        record = private / f"apply-{project}.txn"
        record.write_text(
            json.dumps(
                dict(
                    project=project,
                    files=[
                        dict(
                            source=dict(path=f"src/{name}.py", text="old\n"),
                            revised="new\n",
                        )
                        for name in ("a", "b")
                    ],
                    guards=[
                        [check.name, hashlib.sha256(check.read_bytes()).hexdigest()]
                    ],
                    staged=[
                        [
                            f"src/{stage.name}",
                            hashlib.sha256(stage.read_bytes()).hexdigest(),
                        ]
                    ],
                )
            )
        )
        return first, second, check, stage, record

    @unittest.skipUnless(
        sys.platform == "darwin" and os.environ.get("TC_SLOW_TESTS") == "1",
        "opt-in macOS crash test",
    )
    def test_kill_after_first_rename_and_recover_saved_group(self):
        self.env["HOME"] = str(self.root.parent)
        files = [self.root / f"source-{i}.rs" for i in range(4)]
        original = "const OLD: usize=1;\n" + "// aaa\n" * 18300
        updated = original.replace("OLD", "NEW")
        for f in files:
            f.write_text(original)
        self.server.edits = [
            [dict(file=i, before="const OLD", after="const NEW") for i in range(1, 5)]
        ]
        args = ["--session", "crash", "--file", files[0].name]
        for f in files[1:]:
            args.extend(["--add", f.name])
        master, proc, prompt = self.interactive(*args)
        prompt()
        self.assertIn("const NEW", prompt("/edit rename"))
        with closing(select.kqueue()) as queue, files[0].open() as old:
            watch = select.kevent(
                old.fileno(),
                filter=select.KQ_FILTER_VNODE,
                flags=select.KQ_EV_ADD | select.KQ_EV_ONESHOT,
                fflags=select.KQ_NOTE_DELETE
                | select.KQ_NOTE_RENAME
                | select.KQ_NOTE_LINK,
            )
            queue.control([watch], 0, 0)
            os.write(master, b"/apply\r")
            while True:
                ready = select.select([master, queue], [], [], 4)[0]
                self.assertTrue(ready, "no replacement observed")
                if queue in ready:
                    proc.kill()
                    proc.wait(timeout=2)
                    break
                os.read(master, 8192)
        status = self.run_cli("--recover")
        if "No interrupted" in status:
            self.assertTrue(all(f.read_text() == updated for f in files))
            self.skipTest("OS scheduled SIGKILL after the whole apply completed")
        self.assertIn("applied · source-0.rs", status)
        (record,) = (self.root.parent / ".totemcode").glob("*.txn")
        self.assertEqual(record.stat().st_mode & 0o777, 0o600)
        self.assertIn("+++ b/source-3.rs", self.run_cli("--recover", "diff"))
        self.run_cli("--recover", "finish")
        self.assertTrue(all(f.read_text() == updated for f in files))
        self.assertFalse(list(self.root.glob(".totemcode-stage-*")))
        self.assertFalse(record.exists())
        master, proc, prompt = self.interactive("--resume", "crash")
        self.assertIn("Nothing reapplied", prompt())
        self.assertIn("No pending edit", prompt("/diff"))
        self.quit(master, proc)
        self.assertEqual(len(self.server.calls), 1)

    def test_recover_partial_group_without_model_or_session(self):
        first, second, _, stage, record = self.interrupted_apply()
        master, proc, prompt = self.interactive()
        self.assertIn("Interrupted multi-file write", prompt())
        self.assertIn("applied · src/a.py", prompt("/recover"))
        self.assertIn("original · src/b.py", self.run_cli("--recover"))
        self.assertIn("+++ b/src/b.py", self.run_cli("--recover", "diff"))
        self.assertEqual(second.read_text(), "old\n")
        self.assertIn("1 file written", prompt("/recover finish"))
        self.assertEqual(first.read_text(), second.read_text())
        self.assertFalse(stage.exists() or record.exists())
        self.assertIn("No interrupted", self.run_cli("--recover"))
        self.run_cli("--recover", "finish", success=False)
        self.assertFalse(self.server.calls)
        self.quit(master, proc)

    def test_changed_guard_blocks_finish_but_allows_undo_offline(self):
        first, second, check, stage, record = self.interrupted_apply()
        self.env["TOTEMCODE_BASE_URL"] = "invalid"
        check.write_text("assert False\n")
        self.assertIn("checks.py changed", self.run_cli("--recover"))
        self.run_cli("--recover", "finish", success=False)
        self.assertEqual(second.read_text(), "old\n")
        self.assertIn("1 file written", self.run_cli("--recover", "undo"))
        self.assertEqual(first.read_text(), "old\n")
        self.assertEqual(check.read_text(), "assert False\n")
        self.assertFalse(stage.exists() or record.exists())

    def test_recovery_refuses_conflicts_and_never_removes_edited_stage(self):
        first, second, _, stage, record = self.interrupted_apply()
        second.write_text("my change\n")
        for action in ("finish", "undo"):
            self.run_cli("--recover", action, success=False)
        stage.write_text("keep this\n")
        self.run_cli("--recover", "keep", success=False)
        self.assertTrue(record.exists())
        self.assertEqual(stage.read_text(), "keep this\n")
        stage.rename(self.root / "moved")
        self.run_cli("--recover", "keep")
        self.assertFalse(record.exists())
        self.assertEqual(first.read_text(), "new\n")
        self.assertEqual(second.read_text(), "my change\n")

    def test_added_files_are_explicit_and_read_only_inputs_are_excluded(self):
        other = self.root / "second.rs"
        other.write_text("const VALUE:i32=2;\n")
        self.run_cli("--file", "add.rs", "--add", "add.rs", "test", success=False)
        self.run_cli(
            "--file",
            "add.rs",
            "--add",
            other.name,
            "--test",
            other.name,
            "test",
            success=False,
        )
        self.run_cli("--add", other.name, "test", success=False)
        self.assertEqual(self.server.calls, [])
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("/open", prompt("/add second.rs"))
        prompt("/open add.rs")
        self.assertIn("Added second.rs", prompt("/add seco\t"))
        self.server.edits = [[dict(file=2, before="=2", after="=3")]]
        result = prompt("/edit update")
        self.assertIn("+++ b/second.rs", result)
        self.assertNotIn("+++ b/add.rs", result)
        self.file.write_text("// local update\n")
        self.assertIn("add.rs changed", prompt("/apply"))
        self.assertIn("=2", other.read_text())
        self.quit(master, proc)

    def test_claude_cli_selection_and_account_isolation(self):
        self.env["PATH"] = str(self.root.parent)
        self.env["OPENAI_API_KEY"] = "fixture"
        self.env["TOTEMCODE_ROUTER_KEY"] = "fixture"
        self.env.pop("TOTEMCODE_MODEL")
        exe = self.root.parent / "claude"
        exe.write_text(
            f"#!{sys.executable}\n"
            + r"""
import os,sys,json
from pathlib import Path
assert not list(Path.cwd().iterdir())
assert not any(k.startswith(("TOTEMCODE_","OPENAI_")) for k in os.environ)
for flag in ["--restricted","--safe-mode","--no-session-persistence","--strict-mcp-config","--print"]:
    assert flag in sys.argv
assert sys.argv[sys.argv.index("--tools")+1]==""
assert sys.argv[sys.argv.index("--model")+1]=="sonnet"
assert "fixture task" not in " ".join(sys.argv)
turns=json.loads(sys.stdin.read().split("\n",1)[1])
assert "fixture task" in turns[-1]["content"]
print("adapter OK")
"""
        )
        exe.chmod(0o700)
        master, proc, prompt = self.interactive()
        self.assertIn("1  Claude Code", prompt())
        self.assertIn("Claude Code", prompt("1"))
        self.quit(master, proc)
        self.assertEqual(
            self.run_cli("--model", "cli:claude:sonnet", "fixture task"), "adapter OK\n"
        )
        self.run_cli("--model", "cli:claude:--bad", "fixture task", success=False)
        self.assertEqual(self.server.calls, [])
        self.assertEqual(self.run_cli("--model", "claude", "HTTP model"), "ok ✓\n")
        self.assertEqual(self.server.calls[-1][1]["model"], "claude")

    @unittest.skipUnless(os.name == "posix", "Unix process groups")
    def test_interrupt_stops_local_cli_and_its_worker(self):
        self.env["PATH"] = str(self.root.parent)
        exe = self.root.parent / "codex"
        exe.write_text(
            f"#!{sys.executable}\n"
            + """
import os,sys,subprocess
from pathlib import Path
sys.stdin.read()
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(8)"])
Path(sys.argv[0]).with_suffix(".pids").write_text(f"{os.getpid()} {child.pid}\\n")
child.wait()
"""
        )
        exe.chmod(0o700)
        master, proc, prompt = self.interactive("--model", "codex")
        prompt()
        os.write(master, b"slow native request\r")
        deadline = time.monotonic() + 3
        pids = exe.with_suffix(".pids")
        while not (pids.is_file() and pids.read_text().endswith("\n")):
            self.assertLess(time.monotonic(), deadline)
            if select.select([master], [], [], 0.01)[0]:
                os.read(master, 8192)
        proc.send_signal(signal.SIGINT)
        self.assertIn("Interrupted locally", prompt())
        for pid in map(int, pids.read_text().split()):
            while True:
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    break
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.01)
        self.assertIn("Codex CLI", prompt("/status"))
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_direct_cli_pair_is_opt_in_and_excluded_from_auto(self):
        self.env.pop("TOTEMCODE_AGENTS")
        bin_dir = self.root.parent / "bin"
        bin_dir.mkdir()
        self.env["PATH"] = str(bin_dir)
        (bin_dir / "python3").symlink_to(shutil.which("python3"))
        for name in ("codex", "claude"):
            exe = bin_dir / name
            exe.write_text(
                f"#!{sys.executable}\n"
                + r"""
import json,sys
from pathlib import Path
name=Path(sys.argv[0]).name
turns=json.loads(sys.stdin.read().split("\n",1)[1])
if "original_failure" in turns[-1]["content"]:
    Path(sys.argv[0]).with_suffix(".called").touch()
    print(json.dumps(dict(before="left - right",after="left + right")))
else:
    print(name)
"""
            )
            exe.chmod(0o700)
        self.assertEqual(self.run_cli("@claude review this"), "claude\n")
        self.assertEqual(self.run_cli("@codex review this"), "codex\n")
        self.assertFalse(self.server.calls)
        self.run_cli("--route", "choose")
        names = {a["id"] for a in self.server.calls[0][1]["candidates"]}
        self.assertEqual(names, {"rust", "python", "review"})
        self.server.choice = dict(agentId="claude", abstained=False)
        self.run_cli("@auto choose", success=False)
        (self.root / "maths.py").write_text(
            "def add(left,right): return left - right\n"
        )
        (self.root / "checks.py").write_text(
            "from maths import add\nassert add(3,2)==5\n"
        )
        diff = self.run_cli(
            "--team",
            "codex,claude",
            "--file",
            "maths.py",
            "--test",
            "checks.py",
            "--solve",
            "repair",
        )
        self.assertIn("left + right", diff)
        self.assertTrue((bin_dir / "codex.called").is_file())
        self.assertTrue((bin_dir / "claude.called").is_file())
        self.assertEqual(len(self.server.calls), 2)

    def test_no_silent_fallback(self):
        for agent, abstained in [(None, True), ("unknown", False), ("rust", True)]:
            self.server.choice = dict(agentId=agent, abstained=abstained)
            self.run_cli("@auto fix Rust", success=False)
        self.run_cli("@unknown fix Rust", success=False)
        self.assertEqual([path for path, _ in self.server.calls], ["/v1/route"] * 3)

    def benchmark(self, *args, success=True):
        proc = subprocess.run(
            [
                sys.executable,
                Path(__file__).with_name("compare.py").resolve(),
                "--live",
                "--cli",
                CLI,
                *args,
            ],
            cwd=self.root,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=15,
        )
        self.assertEqual(proc.returncode == 0, success, proc.stderr)
        return [json.loads(line) for line in proc.stdout.splitlines()]

    def test_routing_fixtures_do_not_dispatch_or_leak_answers(self):
        self.env["PATH"] = str(self.root.parent)
        self.server.choice = None
        rows = self.benchmark("--routing-only")
        self.assertEqual(len(self.server.calls), 12)
        self.assertEqual(rows[-1]["total"], 12)
        self.assertEqual(rows[-1]["pairs"], 6)
        for path, payload in self.server.calls:
            self.assertEqual(path, "/v1/route")
            self.assertEqual(set(payload), {"kind", "task", "candidates"})
            self.assertEqual(payload["kind"], "specialist")
        del self.env["TOTEMCODE_ROUTER_URL"]
        self.assertFalse(self.benchmark("--router", success=False))
        self.assertEqual(len(self.server.calls), 12)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_comparison_uses_same_worker_and_grades_all_three_arms(self):
        # The entire subprocess tree sees only our fake adapter and two local tools.
        bin_dir = self.root.parent / "bin"
        bin_dir.mkdir()
        for tool in ["python3", "git"]:
            (bin_dir / tool).symlink_to(shutil.which(tool))
        self.env["PATH"] = str(bin_dir)
        adapter = bin_dir / "codex"
        adapter.write_text(
            f"#!{sys.executable}\n"
            + r"""
import json,os,sys
from pathlib import Path
assert not any(key.startswith("TOTEMCODE_") for key in os.environ)
assert sys.argv[sys.argv.index("--model")+1]=="same-id"
message=sys.stdin.read()
assert "8,3,7" not in message
after="def solve(values):\n    from statistics import median\n    return median(values)\n"
if "workspace-write" in sys.argv:
    Path("solution.py").write_text(after)
    print("complete")
else:
    assert "read-only" in sys.argv
    conversation=json.loads(message.split("\n",1)[1])
    payload=json.loads(conversation[-1]["content"])
    print(json.dumps(dict(before=payload["file"]["text"],after=after)))
"""
        )
        adapter.chmod(0o700)
        self.server.choice = dict(agentId="python", abstained=False)
        rows = self.benchmark("--router", "--case", "median", "--model", "same-id")
        self.assertEqual(
            [row["harness"] for row in rows[:3]], ["routed", "totemcode", "codex"]
        )
        self.assertTrue(all(row["passed"] for row in rows), rows)
        self.assertEqual(len(self.server.calls), 1)
        self.assertTrue(rows[0]["matched_role"])
        self.assertGreaterEqual(rows[0]["route_ms"], 0)
        self.assertEqual(rows[0]["attempts"], 1)
        delegated = self.benchmark(
            "--delegation", "--case", "median", "--model", "same-id"
        )
        self.assertEqual(
            [row["harness"] for row in delegated[:4]],
            ["totemcode", "specialist", "team", "race"],
        )
        self.assertTrue(all(row["passed"] for row in delegated), delegated)
        self.assertEqual([row["attempts"] for row in delegated[4:]], [1, 1, 2, 2])
        self.assertEqual(delegated[2]["selected"], "python")
        self.assertIn(delegated[3]["selected"], ["python", "review"])
        self.assertEqual(len(self.server.calls), 1)
        self.server.choice = dict(agentId="unknown", abstained=False)
        failed = self.benchmark("--router", "--case", "median", success=False)
        self.assertEqual(len(failed), 1)
        self.assertEqual(failed[0]["error"], "route failed")

    def test_piped_mention_is_data(self):
        subprocess.run(
            [CLI],
            cwd=self.root,
            env=self.env,
            check=True,
            capture_output=True,
            input="@auto content from a file",
            text=True,
            timeout=5,
        )
        self.assertEqual(len(self.server.calls), 1)
        self.assertEqual(self.server.calls[0][1]["model"], "personal")

    def interactive(self, *args):
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        proc = subprocess.Popen(
            [CLI, *args],
            cwd=self.root,
            env=self.env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
        )
        os.close(slave)

        def stop():
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=3)

        self.addCleanup(stop)

        def prompt(command=""):
            if command:
                os.write(master, (command + "\r").encode())
            output = b""
            deadline = time.monotonic() + 4
            while not output.endswith("❯ ".encode() + b"\r\x1b[4C\x1b[?2026l"):
                self.assertTrue(
                    select.select(
                        [master], [], [], max(0, deadline - time.monotonic())
                    )[0],
                    output,
                )
                output += os.read(master, 8192)
            self.assertNotRegex(output, rb"\x1b\[[0-9;]*m")
            return output.decode()

        return master, proc, prompt

    def quit(self, master, proc):
        os.write(master, b"/quit\r")
        deadline = time.monotonic() + 3
        while proc.poll() is None and time.monotonic() < deadline:
            if select.select([master], [], [], 0.01)[0]:
                try:
                    if not os.read(master, 8192):
                        break
                except OSError:
                    break
        self.assertEqual(proc.wait(timeout=1), 0)

    def test_menu_history_and_private_default(self):
        self.env["HOME"] = str(self.root.parent)
        del self.env["TOTEMCODE_MODEL"]
        # Discovery must never execute the adapter or depend on the user's login.
        adapter = self.root.parent / "codex"
        adapter.write_text("#!/bin/sh\nexit 95\n")
        adapter.chmod(0o700)
        self.env["PATH"] = str(self.root.parent)
        master, proc, prompt = self.interactive()
        self.assertIn("Type 1", prompt())
        self.assertIn("Codex CLI", prompt("1"))
        self.assertIn("codex", prompt("/sta\t"))
        self.assertIn("Codex CLI", prompt("\x1b[A"))
        self.assertEqual(self.server.calls, [])
        self.assertIn("2  local-model", prompt("/model"))
        self.assertIn("Choose a listed number", prompt("0"))
        self.assertIn("local-model", prompt("2"))
        self.assertIn("Saved local-model", prompt("/default"))
        self.quit(master, proc)
        pref = self.root.parent / ".totemcode" / "default-model"
        self.assertEqual(pref.stat().st_mode & 0o777, 0o600)
        self.assertNotIn(self.env["TOTEMCODE_BASE_URL"], pref.read_text())
        self.run_cli("no implicit choice in scripts", success=False)
        master, proc, prompt = self.interactive("--session", "named")
        self.assertIn("local-model", prompt())
        state = pref.parent / "named.json"
        self.assertEqual(json.loads(state.read_text())["state"]["model"], "local-model")
        before = state.stat()
        self.assertIn("local-model", prompt("/status"))
        self.assertEqual(state.stat().st_mtime_ns, before.st_mtime_ns)
        self.assertEqual(state.stat().st_ino, before.st_ino)
        self.quit(master, proc)
        self.env["TOTEMCODE_BASE_URL"] += "/different"
        master, proc, prompt = self.interactive()
        self.assertIn("choose a model", prompt())
        prompt("/default clear")
        self.assertFalse(pref.exists())
        self.quit(master, proc)
        self.assertEqual(self.server.calls, [("/v1/models", None)])

    def test_search_caps_results_and_completes_local_paths(self):
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        for i in range(36):
            (self.root / f"module {i:02d}.rs").write_text("// common phrase\n")
        subprocess.run(["git", "add", "--", "*.rs"], cwd=self.root, check=True)
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("Attached module 02.rs", prompt("/open module 02\t"))
        self.assertIn("test · add.rs", prompt("/test ad\t"))
        out = prompt("/find common phrase")
        self.assertIn("#30  module 29.rs", out)
        self.assertNotIn("#31", out)
        self.assertIn("No matching result", prompt("/open #31"))
        self.assertIn("Attached module 29.rs", prompt("/open #30"))
        self.assertEqual(self.server.calls, [])
        self.quit(master, proc)

    def test_numbered_search_and_pending_review(self):
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        (self.root / "tests.rs").write_text("// fn add\nmod add;\n")
        subprocess.run(
            ["git", "add", "--", "add.rs", "tests.rs"], cwd=self.root, check=True
        )
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("#1  add.rs", prompt("/find fn add"))
        self.assertIn("No matching result", prompt("/open #0"))
        self.assertIn("Attached add.rs", prompt("/open #1"))
        self.assertIn("already selected for editing", prompt("/test #1"))
        self.assertIn("test · tests.rs", prompt("/test #2"))
        self.assertEqual(self.server.calls, [])
        self.assertIn("left + right", prompt("/edit fix"))
        self.assertIn("pending edit", prompt("/open #1"))
        self.assertIn("left + right", prompt("/diff"))
        self.assertEqual(self.file.read_text(), self.original)
        self.quit(master, proc)

    def test_interactive_review_apply_and_interrupt(self):
        def test_add():
            subprocess.run(
                ["rustc", "--test", "add.rs", "-o", "check"], cwd=self.root, check=True
            )
            return subprocess.run(
                ["./check"], cwd=self.root, capture_output=True, text=True
            )

        baseline = test_add()
        self.assertNotEqual(baseline.returncode, 0)
        self.assertIn("adds ... FAILED", baseline.stdout)
        out = self.run_cli("--edit", "--file", "add.rs", "repair")
        self.assertIn("left + right", out)
        subprocess.run(
            ["git", "apply", "--check", "-"],
            cwd=self.root,
            input=out,
            text=True,
            check=True,
        )
        self.assertEqual(self.file.read_text(), self.original)
        master, proc, prompt = self.interactive()
        self.assertIn("▀▀█▀▀", prompt())
        self.assertFalse(self.server.calls[1:])
        prompt("/open add.rs")
        self.assertIn("left + right", prompt("/edit fix"))
        self.assertEqual(self.file.read_text(), self.original)
        self.assertIn("Applied", prompt("/apply"))
        self.assertIn("left + right", self.file.read_text())
        self.assertEqual(test_add().returncode, 0)
        self.assertIn("No pending edit", prompt("/apply"))
        (self.root / "checks.rs").write_text("mod add;\n")
        self.assertIn("test · checks.rs", prompt("/test checks.rs"))
        prompt("/open checks.rs")
        self.assertNotIn("test ·", prompt("/status"))
        prompt("/test add.rs")
        prompt("/clear")
        self.assertNotIn("test ·", prompt("/status"))
        os.write(master, b"slow call\r")
        deadline = time.monotonic() + 2
        while not self.server.waiting.is_set() and time.monotonic() < deadline:
            if select.select([master], [], [], 0.01)[0]:
                os.read(master, 8192)
        self.assertTrue(self.server.waiting.wait(2))
        proc.send_signal(signal.SIGINT)
        self.assertIn("Interrupted locally", prompt())
        self.assertIn("ok ✓", prompt("next request"))
        self.quit(master, proc)


if __name__ == "__main__":
    unittest.main()
