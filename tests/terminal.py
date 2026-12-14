"""Run against the debug build with only Python's standard library and loopback HTTP."""

import json
import os
import pty
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


CLI = Path(__file__).resolve().parents[1] / "target/debug/totemcode"


class Endpoint(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, data, mime="application/json"):
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.end_headers()
        self.wfile.write(data.encode())

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body))
        if self.path == "/v1/route":
            self.reply(json.dumps(self.server.choice))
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
            if "slow call" in body["messages"][-1]["content"]:
                self.server.waiting.set()
                self.server.release.wait(5)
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

    def test_no_silent_fallback(self):
        for agent, abstained in [(None, True), ("unknown", False), ("rust", True)]:
            self.server.choice = dict(agentId=agent, abstained=abstained)
            self.run_cli("@auto fix Rust", success=False)
        self.run_cli("@unknown fix Rust", success=False)
        self.assertEqual([path for path, _ in self.server.calls], ["/v1/route"] * 3)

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
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        proc = subprocess.Popen(
            [CLI], cwd=self.root, env=self.env, stdin=slave, stdout=slave, stderr=slave
        )
        os.close(slave)

        def stop():
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=3)

        self.addCleanup(stop)

        def prompt(command=""):
            if command:
                os.write(master, (command + "\n").encode())
            output = b""
            deadline = time.monotonic() + 4
            while not output.endswith("❯ ".encode()):
                self.assertTrue(
                    select.select(
                        [master], [], [], max(0, deadline - time.monotonic())
                    )[0],
                    output,
                )
                output += os.read(master, 8192)
            self.assertNotIn(b"\x1b", output)
            return output.decode()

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
        os.write(master, b"slow call\n")
        self.assertTrue(self.server.waiting.wait(2))
        proc.send_signal(signal.SIGINT)
        self.assertIn("Interrupted locally", prompt())
        self.assertIn("ok ✓", prompt("next request"))
        os.write(master, b"/quit\n")
        self.assertEqual(proc.wait(timeout=3), 0)


if __name__ == "__main__":
    unittest.main()
