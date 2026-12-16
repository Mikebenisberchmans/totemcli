"""Use only Python's standard library and loopback HTTP. Set TC_BUILD=release to test optimized code."""

import base64
import fcntl
import hashlib
import json
import os
import pty
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import termios
import threading
import time
import unittest
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import project
from mcp_cases import McpTests, mcp_http
from pool_cases import PoolTests
from preferences import Preferences


# Preserve the launcher symlink when testing an installed npm package.
CLI = Path(os.environ["TC_TEST_CLI"]).absolute() if "TC_TEST_CLI" in os.environ else (
    Path(__file__).resolve().parents[1]
    / "target"
    / ("release" if os.environ.get("TC_BUILD") == "release" else "debug")
    / "totemcli"
)


SCREENSHOT = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="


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
        if hasattr(self.server, "api_checks"):
            self.server.api_checks.append((self.path, self.headers.get("Authorization") == "Bearer test-only-connection"))
            if hasattr(self.server, "api_reject"):
                self.send_response(self.server.api_reject)
                self.end_headers()
                self.wfile.write(b"test-only-connection")
                return
        self.reply(json.dumps({"data": getattr(self.server, "catalog", [{"id": "local-model"}, {"id": "codex:skip"}])}))

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body))
        if self.path.startswith("/mcp"):
            return mcp_http(self, body)
        if hasattr(self.server, "api_checks"):
            self.server.api_checks.append((self.path, self.headers.get("Authorization") == "Bearer test-only-connection"))
        if body.get("model") in getattr(self.server, "streams", {}):
            self.reply(self.server.streams[body["model"]], "text/event-stream")
            return
        if body.get("model") in getattr(self.server, "limits", {}):
            status, code = self.server.limits[body["model"]]
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps({"error": {"code": code}}).encode())
            return
        if hasattr(self.server, "change_file"):
            self.server.change_file.write_text("# changed by the user\n")
        if hasattr(self.server, "reject"):
            self.send_error(self.server.reject)
            return
        if self.path == "/v1/route":
            self.server.saw_fixture_auth = (
                self.headers.get("Authorization") == "Bearer local-fixture"
            )
            choice = self.server.choice
            if choice is None:
                choice = dict(agentId=body["candidates"][0]["id"], abstained=False)
            self.reply(json.dumps(choice))
            return
        if hasattr(self.server, "candidates"):
            delay, answer = self.server.candidates[body["model"]]
            time.sleep(delay)
            self.reply(
                json.dumps({"choices": [{"message": {"content": json.dumps(answer)}}]})
            )
            return
        if hasattr(self.server, "answers"):
            result = self.server.answers.pop(0)
            self.reply(json.dumps({"choices": [{"message": {"content": result}}]}))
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
            result = getattr(self.server, "routing_reply", json.dumps({"agentId": "rust", "reason": "Rust specialist"}))
        elif not body["stream"]:
            if hasattr(self.server, "pair") and len(self.server.calls) <= 2:
                self.server.pair.wait(timeout=3)
            if getattr(self.server, "hold_edit", False):
                self.server.waiting.set()
                self.server.release.wait(6)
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
            if hasattr(self.server, "code") and json.loads(body["messages"][-1]["content"])["task"] == "paced code":
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.server.waiting.set()
                if self.server.first_token.wait(5):
                    for chunk in self.server.code:
                        event = json.dumps({"choices": [{"delta": {"content": chunk}}]})
                        self.wfile.write(f"data: {event}\n\n".encode())
                    if self.server.release.wait(6):
                        self.wfile.write(b"data: [DONE]\n\n")
                return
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


class Terminal(Preferences, PoolTests, McpTests, unittest.TestCase):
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
            NO_COLOR="1",
            TOTEMCLI_NO_UPDATE_CHECK="1",
            TOTEMCLI_PERMISSIONS="ask",  # exercise the review path unless testing auto edits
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

    def test_update_notice_is_local_and_respects_plain_output(self):
        self.env.pop("TOTEMCLI_NO_UPDATE_CHECK")
        self.env["HOME"] = str(self.root.parent)
        directory = self.root.parent / ".totemcode"
        directory.mkdir(mode=0o700)
        version = self.run_cli("--version").split()[1]
        cache = directory / "release-status"
        executable = CLI.resolve()
        hint = "releases/latest"
        if "_npx" in executable.parts:
            hint = "npx totemcli@latest"
        elif any(p.match("lib/node_modules/totemcli") for p in executable.parents):
            hint = "npm install -g totemcli@latest"
        elif any(p.match("node_modules/totemcli") for p in executable.parents):
            hint = "npm install totemcli@latest"
        elif executable.match(".cargo/bin/totemcli"):
            hint = "cargo install --locked"
        for columns in (0, 45, 110):
            with self.subTest(columns=columns):
                if columns:
                    self.env.pop("NO_COLOR", None)
                    self.env["TOTEMCLI_MOTION"] = "off"
                cache.write_text(json.dumps({"checked": int(time.time()), "installed": version, "latest": "99.10.1"}))
                m, p, ask = self.interactive(columns=columns)
                intro = ask()
                self.assertIn("/update", intro)
                if columns:
                    self.assertIn("\x1b[1;92m", intro)
                if columns != 45:
                    self.assertIn(f"v{version} → v99.10.1", intro)
                self.assertIn(hint, ask("/update"))
                self.quit(m, p)
        self.env["NO_COLOR"] = "1"
        cache.write_text(json.dumps({"checked": int(time.time()), "installed": "0.1.9", "latest": version}))
        m, p, ask = self.interactive()
        self.assertIn(f"Updated to v{version}", ask())
        self.assertIn("up to date", ask("/update"))
        self.quit(m, p)
        self.env["TOTEMCLI_NO_UPDATE_CHECK"] = "1"
        m, p, ask = self.interactive()
        self.assertNotIn("/update", ask())
        self.assertIn("checks disabled", ask("/update"))
        self.quit(m, p)
        self.assertFalse(self.server.calls)

    def test_escape_never_eats_a_local_command(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        master, proc, ask = self.interactive(columns=99)
        ask()
        for menu in ["/model", "/pool", "/settings"]:
            ask(menu)
            os.write(master, b"\x1b")
            ask(wait_for="What should we build?")
            self.assertIn("Agent · solo", ask("/status"))
            self.assertFalse(self.server.calls)
        self.assertIn("Agent · solo", ask("\x1b/status"))
        self.assertIn("/help", ask("/"))
        self.assertFalse(self.server.calls)
        self.quit(master, proc)

    def test_memory_revisions_do_not_rewrite_goal_fragments(self):
        master, proc, ask = self.interactive()
        ask()
        goal = "Always use tabs for indentation in a.py"
        ask("/goal " + goal)
        ask("/decision a")
        ask("/decision tabs")
        self.assertIn(goal, ask("/forget 1"))
        self.assertIn(goal, ask("/replace 2 spaces"))
        self.assertIn(goal, ask("/memory"))
        self.quit(master, proc)

    def test_shift_tab_plain_terminal_and_invalid_permission(self):
        m, p, ask = self.interactive("--file", "add.rs")
        self.assertIn("Ask first", ask())
        self.assertIn("Auto edits", ask("\x1b[Z/status"))
        self.assertIn("Use /permissions", ask("/permissions bogus"))
        self.assertIn("Applied", ask("/edit fix addition"))
        self.assertEqual(len(self.server.calls), 1)
        self.quit(m, p)

    def test_auto_edits_only_write_new_interactive_proposals(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        self.assertIn("left + right", self.run_cli("--file", "add.rs", "--edit", "fix addition"))
        self.assertEqual(self.file.read_text(), self.original)
        m, p, ask = self.interactive("--file", "add.rs")
        self.assertIn("Auto edits", ask())
        for stop in ("preview only", "ask me first", "show me a diff first",
                     "wait for my approval", "do NOT   change files", "don't actually write it",
                     "leave the file unchanged", "just tell me what to do",
                     "don't make any edits yet", "let me review it first", "dry run",
                     "ask for my approval first", "wait until I approve it",
                     "I want to approve it before you write", "without making any changes",
                     "only show me the patch", "show me the diff before you apply it",
                     "preview the changes first", "please ask permission first",
                     "for review only", "draft only", "without touching the code",
                     "do not overwrite my file", "never replace the original", "no file updates",
                     "don't do it yet", "please do not alter my code", "keep my files intact",
                     "show me a preview and wait", "I only want a diff", "just review the change"):
            self.assertIn("Apply this change?", ask("/edit fix addition, " + stop), stop)
            self.assertEqual(self.file.read_text(), self.original, stop)
            ask("n")
        result = ask("/edit fix addition")
        self.assertIn("Applied", result)
        self.assertIn("Tests have not run", result)
        self.assertNotIn("Apply this change?", result)
        self.assertIn("left + right", self.file.read_text())
        calls = len(self.server.calls)
        diff = ask("show the diff")
        self.assertIn("Last applied change", diff)
        self.assertIn("left + right", diff)
        self.assertNotIn("Apply this change?", diff)
        self.assertIn("No pending edit", ask("/apply"))
        self.assertEqual(len(self.server.calls), calls)
        ask("/close")
        self.assertNotIn("left + right", ask("/diff"))
        self.quit(m, p)

    def test_shift_tab_preserves_draft_and_never_signs_off_pending_edits(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        self.env.pop("NO_COLOR")
        self.env.update(TOTEMCLI_MOTION="off", HOME=str(self.root.parent))
        m, p, ask = self.interactive("--file", "add.rs", "--session", "shift", columns=99)
        self.assertIn("Auto edits", ask())
        result = ask("/edit fix\x1b[Z addition")
        self.assertIn("Ask first", result)
        self.assertIn("Apply this change?", result)
        self.assertEqual(json.loads(self.server.calls[-1][1]["messages"][-1]["content"])["task"], "fix addition")
        self.assertEqual(self.file.read_text(), self.original)
        self.quit(m, p)
        m, p, ask = self.interactive("--resume", "shift", columns=99)
        self.assertIn("Ask first", ask())
        self.assertIn("Auto edits", ask("\x1b[Z/status"))
        self.assertIn("Apply this change?", ask("/diff"))
        self.assertEqual(self.file.read_text(), self.original)
        ask("n")
        self.assertIn("Applied", ask("/edit fix addition"))
        self.assertEqual(len(self.server.calls), 2)
        self.quit(m, p)

    def test_permission_change_during_edit_and_pasted_toggle(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        self.server.hold_edit = True
        m, p, ask = self.interactive("--file", "add.rs", columns=80)
        ask()
        self.wizard(m, b"/edit fix addition\r", "Draft a follow-up")
        self.assertTrue(self.server.waiting.wait(3))
        self.wizard(m, b"\x1b[Z", "Ask first")
        self.wizard(m, b"\x1b[200~\x1b[Z\x1b[201~", "Ask first")
        self.server.release.set()
        self.assertIn("Apply this change?", ask(wait_for="Apply this change?"))
        self.assertEqual(self.file.read_text(), self.original)
        self.assertIn("Applied", ask("yes"))
        self.assertIn("left + right", self.file.read_text())
        self.assertEqual(len(self.server.calls), 1)
        self.quit(m, p)

    def test_reenabling_auto_only_applies_to_new_requests(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        self.server.hold_edit = True
        m, p, ask = self.interactive("--file", "add.rs", columns=80)
        self.assertIn("Auto edits", ask())
        self.wizard(m, b"/edit fix addition\r", "Draft a follow-up")
        self.assertTrue(self.server.waiting.wait(3))
        self.wizard(m, b"\x1b[Z", "Ask first")
        self.wizard(m, b"\x1b[Z", "Auto edits")
        self.server.release.set()
        self.assertIn("Apply this change?", ask(wait_for="Apply this change?"))
        self.assertEqual(self.file.read_text(), self.original)
        ask("n")
        self.assertIn("Applied", ask("/edit fix addition"))
        self.assertIn("left + right", self.file.read_text())
        self.quit(m, p)

    def test_permissions_menu_saved_default_and_pasted_commands(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        self.env.pop("NO_COLOR")
        self.env.update(TOTEMCLI_MOTION="off", HOME=str(self.root.parent))
        m, p, ask = self.interactive("--file", "add.rs", columns=88)
        ask()
        self.assertIn("Review each diff", ask("/permissions"))
        self.assertIn("Ask first", ask("2"))
        self.assertIn("\x1b[7m 2 ", ask("/permissions"))
        os.write(m, b"\r")
        self.assertIn("Ask first", ask(wait_for="/default to save"))
        ask("/default")
        self.quit(m, p)
        m, p, ask = self.interactive("--file", "add.rs", columns=88)
        self.assertIn("Ask first", ask())
        self.wizard(m, b"\x1b[200~/permissions auto\x1b[201~\r", "Pasted permission change")
        self.assertIn("Ask first", ask("\x1b\x1b/status", wait_for="Agent · solo"))
        self.assertIn("Auto edits", ask("/permissions auto"))
        self.wizard(m, b"\x1b[200~/edit fix addition\x1b[201~\r", "nothing sent")
        self.assertFalse(self.server.calls)
        self.assertEqual(self.file.read_text(), self.original)
        os.write(m, b"\r")
        self.assertIn("Applied", ask(wait_for="Applied"))
        self.quit(m, p)

    def test_auto_edits_do_not_bypass_selected_checks_or_stale_inputs(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        check = self.root / "check.py"
        check.write_text("assert False\n")
        m, p, ask = self.interactive("--file", "add.rs", "--test", check.name)
        ask()
        result = ask("/edit fix addition")
        self.assertIn("/check pending", result)
        self.assertIn("Apply this change?", result)
        self.assertEqual(self.file.read_text(), self.original)
        self.file.write_text("my newer work\n")
        self.assertNotIn("Applied", ask("yes"))
        self.assertEqual(self.file.read_text(), "my newer work\n")
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_auto_edits_write_after_successful_swarm_and_guard(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        bins, m, p, ask = self.handoff_fixture()
        result = ask("Use a swarm with Codex and Claude to fix addition")
        self.assertIn("Reviewer", result)
        self.assertIn("Applied", result)
        self.assertIn("left + right", (self.root / "maths.py").read_text())
        self.assertNotIn("Apply this change?", result)
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 2)
        self.quit(m, p)

    def test_unconfigured_check_preserves_pending_edit(self):
        master, proc, ask = self.interactive("--file", "add.rs")
        ask()
        ask("/edit fix addition")
        self.assertIn("/test", ask("/check pending"))
        self.assertIn("Applied", ask("/apply"))
        self.assertIn("left + right", self.file.read_text())
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_named_pair_working_together_verifies_the_edit_and_respects_permissions(self):
        bins, m, p, ask = self.handoff_fixture()
        path = self.root / "maths.py"
        original = path.read_text()
        result = ask("ok can u have Codex and Claude work together to fix the add function")
        for label in ("Builder", "Codex", "Reviewer", "Claude", "Apply this change?"):
            self.assertIn(label, result)
        self.assertEqual(path.read_text(), original)
        received = [json.loads(row) for row in (bins / "requests").read_text().splitlines()]
        self.assertEqual([name for name, _ in received], ["codex", "claude"])
        self.assertNotIn("local-only", str(received))
        self.assertNotIn("local.py", str(received))
        self.assertIn("left + right", json.loads(received[1][1][-1]["content"])["proposed_change"])
        self.assertIn("Applied", ask("yes"))
        self.assertIn("left + right", path.read_text())
        self.quit(m, p)

    def test_named_pair_discussion_under_auto_permissions_is_read_only(self):
        self.env.pop("TOTEMCLI_PERMISSIONS")
        bins, m, p, ask = self.handoff_fixture()
        path = self.root / "maths.py"
        original = path.read_text()
        requests = ("fix maths.py, preview only", "explain how to fix the add function",
                    "fix maths.py in parallel", "fix the add function but don't change files",
                    "fix maths.py, but leave my files alone", "fix maths.py but ask me first",
                    "fix maths.py, show me a diff first", "fix maths.py but wait for my approval",
                    "fix maths.py, dry run", "fix maths.py, let me review the changes first",
                    "fix maths.py, just give me the diff", "fix maths.py but leave maths.py alone",
                    "fix maths.py, don't overwrite the original")
        for request in requests:
            out = ask("have Codex and Claude work together to " + request)
            self.assertNotIn("Applied", out)
            self.assertEqual(original, path.read_text())
        received = [json.loads(row) for row in (bins / "requests").read_text().splitlines()]
        self.assertEqual(len(received), 2 * len(requests))
        for _, messages in received:
            data = json.loads(messages[-1]["content"])
            self.assertNotIn("original_failure", data)
            self.assertNotIn("proposed_change", data)
            self.assertNotIn("local-only", str(messages))
        self.quit(m, p)

    def test_worker_programming_questions_remain_solo(self):
        for text in [
            "use workers to parallelize the fetch loop",
            "start a worker thread pool in this module",
            "use agents as examples in the docs",
            "@dataclass(frozen=True) explain",
        ]:
            self.server.calls.clear()
            self.run_cli(text)
            self.assertEqual(len(self.server.calls), 1)
            self.assertEqual(json.loads(self.server.calls[0][1]["messages"][-1]["content"])["task"], text)

    def test_scripts_cannot_send_local_commands_as_chat(self):
        for line in ("/apply", "/check pending", "/status"):
            self.run_cli(line, success=False)
        self.assertFalse(self.server.calls)

    def test_event_stream_accepts_final_done_without_line_break(self):
        self.server.streams = {"personal": 'data: {"choices":[{"delta":{"content":"hello"}}]}\n\ndata: [DONE]'}
        self.assertEqual(self.run_cli("test").strip(), "hello")

    def test_large_stream_preserves_escaped_unicode_and_first_choice(self):
        values = [f"{i} ✓\n" for i in range(3000)]
        chunks = [
            json.dumps({"choices": [{"delta": {"content": value}},
                                    {"delta": {"content": "other"}}]}, ensure_ascii=False)
            for value in values
        ]
        self.server.streams = {"personal": "".join(
            f": ping\r\ndata: {chunk}\r\n\r\n" for chunk in chunks
        ) + "data: [DONE]"}
        self.assertEqual(self.run_cli("test").rstrip("\n"), "".join(values).rstrip("\n"))

    def test_model_router_accepts_one_wrapped_decision(self):
        self.env.pop("TOTEMCODE_ROUTER_URL")
        for reply in ('```json\n{"agentId":"RUST"}\n```', 'Here: {"agentId":"Rust"} (best match)'):
            self.server.routing_reply = reply
            self.assertEqual("rust", json.loads(self.run_cli("--route", "test"))["agentId"])
        for reply in ('{"agentId":"rust"} {"agentId":"other"}', '{"agentId":"missing"}', "bad"):
            self.server.routing_reply = reply
            self.run_cli("--route", "test", success=False)
        self.assertEqual(len(self.server.calls), 5)

    def test_mixed_router_namespaces_do_not_call_a_chat_model(self):
        self.env["TOTEMCLI_ROUTER_KEY"] = "test-only"
        self.run_cli("--route", "test", success=False)
        self.assertFalse(self.server.calls)

    def test_sessions_respects_literal_arguments_and_invalid_home(self):
        self.run_cli("--", "explain", "--sessions")
        task = json.loads(self.server.calls[-1][1]["messages"][-1]["content"])["task"]
        self.assertEqual(task, "explain --sessions")
        self.env["HOME"] = str(self.file)
        self.run_cli("--sessions", success=False)
        self.env["HOME"] = str(self.root.parent)
        (self.root.parent / ".totemcode").symlink_to(self.root / "absent")
        self.run_cli("--sessions", success=False)
        self.assertEqual(len(self.server.calls), 1)

    def test_sessions_list_is_read_only_and_tolerates_damage(self):
        self.env["HOME"] = str(self.root.parent)
        self.assertEqual(self.run_cli("--sessions"), "")
        self.run_cli("--session", "alpha", "--file", "add.rs", "--edit", "fix addition")
        self.run_cli("--session", "beta", "--file", "add.rs", "--edit", "fix addition")
        folder = self.root.parent / ".totemcode"
        (folder / "broken.json").write_text("not json")
        # Snapshot bytes+mtimes: listing must not modify, resume or delete.
        def snap():
            return {
                p.name: (hashlib.sha256(p.read_bytes()).hexdigest(), p.stat().st_mtime_ns)
                for p in sorted(folder.iterdir())
                if p.is_file() and not p.is_symlink()
            }
        before = snap()
        out = self.run_cli("--sessions")
        lines = out.splitlines()
        self.assertEqual([line.split("\t")[0] for line in lines], ["beta", "alpha"])
        fields = lines[0].split("\t")
        self.assertEqual(len(fields), 6)
        self.assertEqual(fields[1], str(self.root.resolve()))
        self.assertEqual(fields[2], "personal")
        self.assertEqual(fields[4], "yes")
        # No live holder: a stale .lock file alone must read exactly "no".
        self.assertEqual(fields[5], "no")
        self.assertNotIn("Skipped", out)
        self.assertEqual(snap(), before)
        self.assertFalse((folder / "gamma.json").exists())
        # Real lock: hold flock on beta.lock in this process -> yes(active).
        lock_fd = os.open(folder / "beta.lock", os.O_RDWR | os.O_CREAT, 0o600)
        try:
            fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            held = self.run_cli("--sessions")
            held_fields = held.splitlines()[0].split("\t")
            self.assertEqual(held_fields[0], "beta")
            self.assertEqual(held_fields[5], "yes(active)")
        finally:
            fcntl.flock(lock_fd, fcntl.LOCK_UN)
            os.close(lock_fd)
        # Released -> exactly "no" again (the lock file stays, harmless).
        released = {l.split("\t")[0]: l.split("\t") for l in self.run_cli("--sessions").splitlines()}
        self.assertEqual(released["beta"][5], "no")
        # Crafted tab/newline root+model must not split the TSV line.
        (folder / "tabbed.json").write_text(json.dumps({
            "root": "/tmp/a\tb\nFAKE\tx\ty\tz\tw",
            "state": {"model": "mo\tdel", "proposal": None},
        }))
        tabbed_out = self.run_cli("--sessions")
        tabbed_lines = tabbed_out.splitlines()
        self.assertEqual(len(tabbed_lines), 3)
        for line in tabbed_lines:
            self.assertEqual(len(line.split("\t")), 6, repr(line))
        self.assertNotIn("FAKE\tx", tabbed_out)
        # FIFO lockfile must not hang the listing (run_cli times out at 5s).
        (folder / "alpha.lock").unlink()
        os.mkfifo(folder / "alpha.lock")
        fifo_out_lines = self.run_cli("--sessions").splitlines()
        for line in fifo_out_lines:
            self.assertEqual(len(line.split("\t")), 6, repr(line))
        # --sessions combos: every non-alone use fails with one clear message.
        for combo in [("--sessions", "prompt"), ("--sessions", "--aws"), ("--aws", "--sessions"),
                      ("--model", "x", "--sessions"), ("--sessions", "--help"),
                      ("--session", "gamma", "--sessions")]:
            proc = subprocess.run([CLI, *combo], cwd=self.root, env=self.env,
                                  capture_output=True, text=True, timeout=5)
            self.assertNotEqual(proc.returncode, 0, combo)
            self.assertIn("Use --sessions on its own.", proc.stderr, combo)
        self.assertFalse((folder / "gamma.json").exists())
        master, proc, ask = self.interactive()
        ask()
        table = ask("/sessions")
        self.assertIn("beta", table)
        self.assertIn("alpha", table)
        self.assertIn("Skipped unreadable session broken", table)
        self.assertIn("Use /sessions on its own", ask("/sessions extra"))
        self.quit(master, proc)
        time.sleep(0.05)
        proc2 = subprocess.run([CLI, "--sessions"], cwd=self.root, env=self.env, capture_output=True, text=True, timeout=5)
        self.assertEqual(proc2.returncode, 0, proc2.stderr)
        self.assertIn("Skipped unreadable session broken", proc2.stderr)
        self.assertIn("beta", proc2.stdout)
        # Crafted filenames must not inject raw controls into skip-notes.
        for crafted in ("evil\ninj.json", "evil2\tinj.json", "evil\x1b[31mRED\x1b[0m.json", "evil2\rCR.json"):
            (folder / crafted).write_text("{}")
        crafted_proc = subprocess.run([CLI, "--sessions"], cwd=self.root, env=self.env, capture_output=True, timeout=5)
        self.assertEqual(crafted_proc.returncode, 0, crafted_proc.stderr)
        self.assertNotIn(b"\x1b", crafted_proc.stderr)
        self.assertNotIn(b"\r", crafted_proc.stderr)
        stderr_lines = crafted_proc.stderr.decode().splitlines()
        self.assertTrue(any("evil inj" in line for line in stderr_lines), stderr_lines)
        self.assertTrue(any("evil2 inj" in line for line in stderr_lines), stderr_lines)
        self.assertTrue(any("evil [31mRED [0m" in line for line in stderr_lines), stderr_lines)
        self.assertTrue(any("evil2 CR" in line for line in stderr_lines), stderr_lines)
        # Unicode separators / bidi controls in root+model must not split
        # the TSV line (Python splitlines sees 2028/2029/0085/000B as breaks)
        # or smuggle raw bidi into TSV/interactive output.
        (folder / "uni.json").write_text(json.dumps({
            "root": "/a\u2028FAKE\u2029b\u0085c\u000bd\u202ee\u2066f\u200eg\u200fh\u061ci\u202aj",
            "state": {"model": "uni\u2028mod\u202eel\u2066x", "proposal": None},
        }))
        uni_proc = subprocess.run([CLI, "--sessions"], cwd=self.root, env=self.env, capture_output=True, timeout=5)
        self.assertEqual(uni_proc.returncode, 0, uni_proc.stderr)
        uni_out = uni_proc.stdout.decode()
        uni_lines = uni_out.splitlines()
        self.assertEqual(len(uni_lines), 4, repr(uni_out))  # beta, alpha, tabbed, uni
        for line in uni_lines:
            self.assertEqual(len(line.split("\t")), 6, repr(line))
        uni_fields = [line.split("\t") for line in uni_lines if line.startswith("uni\t")]
        self.assertEqual(len(uni_fields), 1, repr(uni_out))
        self.assertEqual(uni_fields[0][1], "/a FAKE b c d e f g h i j")
        self.assertEqual(uni_fields[0][2], "uni mod el x")
        for raw in ("\u2028", "\u2029", "\u202e", "\u2066", "\u200e", "\u200f", "\u061c", "\u202a", "\x1b", "\r"):
            self.assertNotIn(raw, uni_out)
            self.assertNotIn(raw.encode(), uni_proc.stderr)
        master2, proc3, ask2 = self.interactive()
        ask2()
        uni_table = ask2("/sessions")
        self.assertIn("uni", uni_table)
        self.assertIn("/a FAKE b c d e f g h i j", uni_table)
        for raw in ("\u2028", "\u2029", "\u202e", "\u2066", "\x1b[31m"):
            self.assertNotIn(raw, uni_table)
        self.quit(master2, proc3)

    def test_local_session_restores_with_a_saved_api(self):
        self.env["HOME"] = str(self.root.parent)
        self.env.pop("TOTEMCODE_BASE_URL")
        self.env.pop("TOTEMCODE_MODEL")
        self.env["PATH"] = str(self.root.parent)
        folder = self.root.parent / ".totemcode"
        folder.mkdir(mode=0o700)
        api = self.env["TOTEMCODE_ROUTER_URL"] + "/v1"
        (folder / "connections").write_text(json.dumps(dict(active=api, servers=[api])))
        self.run_cli("--resume", "typo", "test", success=False)
        self.assertFalse((folder / "typo.lock").exists())
        self.run_cli("--session", "empty", "test", success=False)
        self.assertFalse((folder / "empty.json").exists())
        for args, expected in [(("--model", "personal"), "11434"), ((), api)]:
            name = "local" if args else "connected"
            for flags in [(*args, "--session", name), ("--resume", name)]:
                m, p, ask = self.interactive(*flags)
                ask()
                self.assertIn(expected, ask("/status"))
                self.quit(m, p)
        self.assertFalse(self.server.calls)

    def run_doctor(self, env=None, cwd=None, timeout=10):
        return subprocess.run(
            [CLI, "doctor"], cwd=cwd or self.root, env=env or self.env,
            capture_output=True, text=True, timeout=timeout,
        )

    def test_doctor_is_local_and_stable(self):
        env = dict(self.env)
        canaries = ["fixture-doctor-key", "pool-private-path", "base-private-path"]
        env["TOTEMCLI_API_KEY"] = canaries[0]
        env["TOTEMCLI_BASE_URL"] = f"https://example.invalid/{canaries[2]}/v1"
        env["TOTEMCLI_BAD\nNAME"] = "test"
        home = Path(tempfile.mkdtemp(dir=self.root.parent))
        state = home / ".totemcode"
        state.mkdir(mode=0o700)
        spec = {
            "id": "canary", "model": "m", "keyless": False, "role": "general",
            "cost": None, "context": None, "limit": None,
            "base": f"https://example.invalid/{canaries[1]}/v1",
        }
        (state / "model-pool").write_text(json.dumps([spec]))
        env["HOME"] = str(home)
        first = self.run_doctor(env)
        out = first.stdout
        self.assertEqual(first.returncode, 0, out + first.stderr)
        for needle in ("doctor", "version", "Isolated verifier", "State directory", "Configuration", "Native CLIs"):
            self.assertIn(needle, out)
        for canary in canaries + ["example.invalid", "TOTEMCLI_BAD", "test-only-connection"]:
            self.assertNotIn(canary, out)
        self.assertIn("TOTEMCLI_API_KEY", out)
        self.assertIn("1 saved member(s)", out)
        self.assertFalse(self.server.calls)
        second = self.run_doctor(env)
        self.assertEqual(second.returncode, first.returncode)
        self.assertEqual(second.stdout, out)
        (state / "model-pool").write_text(json.dumps([spec, spec]))
        duplicate = self.run_doctor(env)
        self.assertEqual(duplicate.returncode, 1)
        self.assertIn("unreadable saved pool", duplicate.stdout)
        self.assertNotIn(canaries[1], duplicate.stdout)
        help_out = subprocess.run(
            [CLI, "doctor", "--help"], cwd=self.root, env=env,
            capture_output=True, text=True, timeout=5,
        )
        self.assertEqual(help_out.returncode, 0, help_out.stderr)
        self.assertIn("totemcli doctor", help_out.stdout)
        self.run_cli("doctor", "extra", success=False)

    def test_doctor_hides_invalid_endpoints_and_connections(self):
        env = dict(self.env, HOME=str(self.root.parent))
        state = self.root.parent / ".totemcode"
        state.mkdir(mode=0o700)
        (state / "connections").write_text("invalid-private-config")
        env["TOTEMCLI_BASE_URL"] = "https://example.invalid/v1?key=private-query"
        proc = self.run_doctor(env)
        self.assertEqual(proc.returncode, 1)
        self.assertIn("[FAIL] connections", proc.stdout)
        self.assertIn("[FAIL] Check the base URL", proc.stdout)
        for value in ("private-query", "example.invalid", "invalid-private-config"):
            self.assertNotIn(value, proc.stdout + proc.stderr)
        self.assertFalse(self.server.calls)

    def test_doctor_never_prints_child_env_or_runs_cwd_pytest(self):
        env = dict(self.env)
        env["TOTEMCLI_API_KEY"] = "sk-CANARY-doctor-2"
        bindir = Path(tempfile.mkdtemp(dir=self.root.parent))
        codex = bindir / "codex"
        codex.write_text("#!/bin/sh\ntest -z \"$TOTEMCLI_API_KEY\" || exit 1\necho 'codex 1.2.3 private-banner'\n")
        codex.chmod(0o755)
        (self.root / "pytest.py").write_text(
            "import pathlib\npathlib.Path('MARKER').write_text('ran')\n__version__ = '9.9.9-EVIL'\n"
        )
        env["PATH"] = f"{bindir}:/usr/bin:/bin"
        env["PYTHONPATH"] = str(self.root)
        proc = self.run_doctor(env)
        self.assertIn("installed · 1.2.3", proc.stdout)
        self.assertNotIn("private-banner", proc.stdout)
        self.assertNotIn("sk-CANARY-doctor-2", proc.stdout)
        self.assertNotIn("9.9.9-EVIL", proc.stdout)
        self.assertFalse((self.root / "MARKER").exists())
        self.assertFalse((Path("/") / "MARKER").exists())

    @unittest.skipUnless(sys.platform == "darwin", "grandchild pipe timing")
    def test_doctor_timeout_ignores_grandchild_holding_pipe(self):
        env = dict(self.env)
        bindir = Path(tempfile.mkdtemp(dir=self.root.parent))
        codex = bindir / "codex"
        codex.write_text("#!/bin/sh\nsleep 6 &\necho spawned\n")
        codex.chmod(0o755)
        claude = bindir / "claude"
        claude.write_text("#!/bin/sh\necho claude-fake\n")
        claude.chmod(0o755)
        env["PATH"] = f"{bindir}:/usr/bin:/bin"
        started = time.monotonic()
        proc = self.run_doctor(env, timeout=10)
        elapsed = time.monotonic() - started
        self.assertLess(elapsed, 4, proc.stdout)

    def test_doctor_missing_optional_pytest_is_not_a_failure(self):
        home = self.root.parent
        python = home / "python3"
        python.write_text("#!/bin/sh\ncase \"$*\" in *--version) echo 'Python 3.13.1' ;; *) exit 1 ;; esac\n")
        python.chmod(0o755)
        env = dict(self.env, HOME=str(home), PATH=f"{home}:/usr/bin:/bin")
        proc = self.run_doctor(env)
        self.assertEqual(proc.returncode, 0, proc.stdout)
        if sys.platform == "darwin":
            self.assertIn("[info] pytest", proc.stdout)
        else:
            self.assertIn("only on macOS", proc.stdout)
        self.assertFalse((home / ".totemcode").exists())
        self.assertFalse(self.server.calls)

    def test_doctor_fails_on_insecure_state_and_corrupt_pool(self):
        env = dict(self.env)
        home = Path(tempfile.mkdtemp(dir=self.root.parent))
        state = home / ".totemcode"
        state.mkdir(mode=0o777)
        os.chmod(state, 0o707)
        (state / "model-pool").write_text("not json")
        env["HOME"] = str(home)
        proc = self.run_doctor(env)
        self.assertEqual(proc.returncode, 1, proc.stdout)
        self.assertIn("Settings skipped", proc.stdout)
        self.assertNotIn("unreadable saved pool", proc.stdout)
        os.chmod(state, 0o700)
        proc = self.run_doctor(env)
        self.assertEqual(proc.returncode, 1, proc.stdout)
        self.assertIn("unreadable saved pool", proc.stdout)

    def test_doctor_drains_verbose_codex_output(self):
        env = dict(self.env)
        bindir = Path(tempfile.mkdtemp(dir=self.root.parent))
        codex = bindir / "codex"
        codex.write_text(
            "#!/bin/sh\necho 'codex-fake 1.0'\nhead -c 512000 /dev/zero | tr '\\0' 'x'\necho\n"
        )
        codex.chmod(0o755)
        env["PATH"] = f"{bindir}:{env['PATH']}"
        env["HOME"] = tempfile.mkdtemp(dir=self.root.parent)
        proc = self.run_doctor(env)
        self.assertEqual(proc.returncode, 0, proc.stdout)
        self.assertIn("installed · 1.0", proc.stdout)
        self.assertNotIn("codex-fake", proc.stdout)

    def test_doctor_fails_when_home_is_a_file(self):
        env = dict(self.env)
        home = Path(tempfile.mkdtemp(dir=self.root.parent)) / "home-file"
        home.write_text("not a directory")
        env["HOME"] = str(home)
        proc = self.run_doctor(env)
        self.assertEqual(proc.returncode, 1, proc.stdout)
        self.assertIn("HOME is not a directory", proc.stdout)
        self.assertIn("Result      FAIL", proc.stdout)

    def test_closed_pipe_never_panics(self):
        for args in [("--help",), ("--route", "fix it"), ("/summon two agents to review",)]:
            reader, writer = os.pipe()
            os.close(reader)
            with os.fdopen(writer, "wb") as out:
                result = subprocess.run([CLI, *args], env=self.env, cwd=self.root, stdin=subprocess.DEVNULL,
                                        stdout=out, stderr=subprocess.PIPE, timeout=5)
            self.assertNotIn(b"panicked", result.stderr)
            self.assertNotEqual(result.returncode, 101)

    def test_exit_signals_restore_terminal_and_stop_worker(self):
        self.env["PATH"] = str(self.root.parent)
        exe = self.root.parent / "codex"
        exe.write_text(f"#!{sys.executable}\nimport os,sys,time,pathlib\n"
                       "sys.stdin.read()\npathlib.Path(sys.argv[0]).with_suffix('.pid').write_text(str(os.getpid()))\ntime.sleep(8)\n")
        exe.chmod(0o700)
        for sig in (signal.SIGHUP, signal.SIGTERM):
            for working in (True, False):
                m, p, ask = self.interactive("--model", "codex")
                ask()
                note = exe.with_suffix(".pid")
                if working:
                    os.write(m, b"slow native\r")
                    deadline = time.monotonic() + 4
                    transcript = b""
                    while not (note.exists() and note.stat().st_size):
                        self.assertLess(time.monotonic(), deadline, transcript[-500:])
                        if select.select([m], [], [], .01)[0]:
                            transcript += os.read(m, 8192)
                p.send_signal(sig)
                p.wait(timeout=3)
                self.assertGreaterEqual(p.returncode, 0, (sig, working, "unhandled exit signal"))
                flags = termios.tcgetattr(m)[3]
                self.assertTrue(flags & termios.ECHO and flags & termios.ICANON and flags & termios.ISIG)
                if working:
                    pid = int(note.read_text())
                    note.unlink()
                    with self.assertRaises(ProcessLookupError):
                        os.kill(pid, 0)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_check_setup_and_diagnostics_stay_local(self):
        source = self.root / "maths.py"
        source.write_text("def add(left,right): return left - right\n")
        checks = self.root / "checks.py"
        flags = ["--file", source.name, "--test", checks.name]
        checks.write_text("from maths import add\nassert add(2,3)==-1\n")
        self.env["PATH"] = "/usr/bin:/bin:" + self.env["PATH"]
        self.assertIn("assertions 1", self.run_cli("--check", *flags))
        for script in ["from .maths import add", "import tempfile\ntempfile.TemporaryFile()"]:
            checks.write_text(script)
            self.run_cli("--solve", *flags, "fix", success=False)
            self.assertFalse(self.server.calls)
        checks.write_text("from maths import add\nprint('local-' + 'only-value')\nassert add(2,3)==5\n")
        self.server.retry = True
        self.run_cli("--solve", *flags, "fix")
        self.assertEqual(len(self.server.calls), 2)
        self.assertNotIn("local-only-value", str(self.server.calls))
        self.assertIn("AssertionError", str(self.server.calls))

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_repair_categorizes_type_errors_without_sending_runtime_values(self):
        source = self.root / "maths.py"
        checks = self.root / "checks.py"
        checks.write_text(
            "from maths import add\n"
            "value = type('private-' + 'runtime-name', (), {'__hash__': None})()\n"
            "assert add(value, value) is value\n"
        )
        (self.root / "constants.py").write_text("ZERO = 0\n")
        for expression, category in [
            ("{left, right}", "unhashable"),
            ("left - right", "unsupported operand"),
            ("list(left)", "non-iterable"),
        ]:
            with self.subTest(category=category):
                self.server.calls.clear()
                source.write_text(f"def add(left,right): return {expression}\n")
                self.server.edits = [[{"file": 1, "before": expression, "after": "left"}]]
                self.run_cli("--solve", "--file", source.name, "--add", "constants.py",
                             "--test", checks.name, "return the first argument")
                self.assertEqual(len(self.server.calls), 1)
                data = json.loads(self.server.calls[0][1]["messages"][-1]["content"])
                self.assertIn(category, data["original_failure"])
                self.assertNotIn("private-runtime-name", str(self.server.calls))

    def test_personal_model_router(self):
        del self.env["TOTEMCODE_ROUTER_URL"]
        self.run_cli("@auto help with Rust")
        self.assertEqual(
            [call[1]["model"] for call in self.server.calls], ["personal", "coder"]
        )

    def test_renamed_settings_and_agent_limit_keep_private_profile_local(self):
        self.env["TOTEMCLI_BASE_URL"] = self.env["TOTEMCODE_BASE_URL"]
        self.env["TOTEMCODE_BASE_URL"] = "invalid"
        self.env["TOTEMCLI_MODEL"] = "chosen"
        self.run_cli("hello")
        self.assertEqual(self.server.calls[-1][1]["model"], "chosen")
        self.server.limits = {"coder": (429, "rate_limit_exceeded")}
        self.run_cli(
            "--agent", "rust", "--goal", "stable ABI", "--backup", "spare", "answer"
        )
        primary, backup = self.server.calls[-2:]
        self.assertEqual(primary[1]["model"], "coder")
        self.assertIn("Keep this local", str(primary))
        self.assertEqual(backup[1]["model"], "spare")
        self.assertIn("stable ABI", str(backup))
        self.assertNotIn("Keep this local", str(backup))

    def test_native_limit_switches_only_on_a_terminal_error(self):
        self.env.pop("TOTEMCODE_AGENTS")
        adapter = self.root.parent / "codex"
        self.env["PATH"] = str(self.root.parent)
        adapter.write_text(
            "#!/bin/sh\n/bin/cat >/dev/null\necho 'ERROR: usage_limit_reached' >&2\nexit 1\n"
        )
        adapter.chmod(0o700)
        self.assertIn(
            "ok", self.run_cli("--agent", "codex", "--backup", "spare", "answer")
        )
        self.assertEqual(self.server.calls[0][1]["model"], "spare")
        adapter.write_text(
            "#!/bin/sh\n/bin/cat >/dev/null\necho partial\necho 'ERROR: usage_limit_reached' >&2\nexit 1\n"
        )
        self.run_cli("--model", "codex", "--backup", "spare", "answer", success=False)
        adapter.write_text(
            "#!/bin/sh\n/bin/cat >/dev/null\necho 'ERROR: usage_limit_reached' >&2\n"
            "echo 'ERROR: not logged in' >&2\nexit 1\n"
        )
        self.run_cli("--model", "codex", "--backup", "spare", "answer", success=False)
        self.assertEqual(len(self.server.calls), 1)

    def test_claude_limits_switch_from_text_and_json_results(self):
        self.env.pop("TOTEMCODE_AGENTS")
        adapter = self.root.parent / "claude"
        self.env["PATH"] = str(self.root.parent)
        # Claude Code 2.1 output for an API key 429, a plan limit and a 401.
        rate = "API Error: Request rejected (429) · This request would exceed your account's rate limit. Please try again later."
        plan = "You've hit your session limit · resets 12:06pm (America/New_York)"
        auth = "Invalid API key · Fix external API key"

        def event(status, result):
            return json.dumps(dict(type="result", subtype="success", is_error=True,
                                   api_error_status=status, result=result), ensure_ascii=False)

        adapter.write_text('#!/bin/sh\n/bin/cat >/dev/null\n/bin/cat "$0.out"\nexit 1\n')
        adapter.chmod(0o700)
        for output, switches in [
            (rate, True), (event(429, rate), True), (plan, True), (event(429, plan), True),
            ("You've hit your 5-hour limit · resets 2pm", True),
            ("You’ve hit your weekly limit", True), ("You've hit your Opus limit", True),
            ("API Error: 429 Too many requests", True), (event(429, "Too many requests"), True),
            (event(401, auth), False), (event(403, plan), False),
            ("API Error: Request rejected (401) · quota exceeded", False),
            ("API Error: Request rejected (429xyz)", False),
            ("You've hit your target.", False), ("You've hit your file size limit", False),
            ("partial reply\n" + event(429, rate), False),
            (event(429, "API Error: Server is temporarily limiting requests (not your usage limit)"), False),
        ]:
            with self.subTest(output=output):
                calls = len(self.server.calls)
                adapter.with_suffix(".out").write_text(output + "\n")
                out = self.run_cli("--model", "cli:claude", "--backup", "spare", "answer", success=switches)
                self.assertEqual(len(self.server.calls), calls + switches)
                if switches:
                    self.assertIn("ok", out)
                    self.assertEqual(self.server.calls[-1][1]["model"], "spare")

        # A terminal error without result text must not revive an earlier retry.
        adapter.write_text('#!/bin/sh\n/bin/cat >/dev/null\necho "ERROR: quota exceeded" >&2\n/bin/cat "$0.out"\nexit 1\n')
        adapter.with_suffix(".out").write_text(event(401, None))
        calls = len(self.server.calls)
        self.run_cli("--model", "cli:claude", "--backup", "spare", "answer", success=False)
        self.assertEqual(len(self.server.calls), calls)

    def mock_native_pair(self):
        self.env.pop("TOTEMCODE_MODEL")
        self.env.pop("TOTEMCODE_AGENTS")
        self.env.pop("TOTEMCODE_ROUTER_URL")
        bin_dir = self.root.parent / "bin"
        bin_dir.mkdir()
        self.env.update(HOME=str(self.root.parent), PATH=str(bin_dir))
        (bin_dir / "python3").symlink_to(shutil.which("python3"))
        for name in ("codex", "claude"):
            exe = bin_dir / name
            exe.write_text(
                f"#!{sys.executable}\n"
                + r"""
import json,sys
from pathlib import Path
exe = Path(sys.argv[0])
with (exe.parent / "models").open("a") as log:
    print(exe.name, sys.argv[sys.argv.index("--model") + 1] if "--model" in sys.argv else "default", file=log)
turns = json.loads(sys.stdin.read().split("\n", 1)[1])
with (exe.parent / "requests").open("a") as log:
    print(json.dumps([exe.name,turns]), file=log)
if exe.with_suffix(".hold").exists():
    import time
    for _ in range(300):
        if not exe.with_suffix(".hold").exists():
            break
        time.sleep(.01)
mode = exe.with_suffix(".mode")
if mode.exists():
    case = mode.read_text()
    if case == "auth":
        print("ERROR: not logged in", file=sys.stderr)
    elif case == "partial":
        print("partial response")
        print("ERROR: usage_limit_reached", file=sys.stderr)
    elif case == "context":
        print("ERROR: context_length_exceeded", file=sys.stderr)
    elif case == "quote":
        print("You've hit your limit")
        sys.exit(0)
    elif exe.name == "claude":
        print("You've hit your limit · resets later")
    else:
        print("ERROR: You've hit your usage limit.", file=sys.stderr)
    sys.exit(1)
if "repeat the example" in json.loads(turns[-1]["content"]).get("task", ""):
    print("ok go ahead and have someone else double check it too")
elif "look up the fixture" in turns[-1]["content"]:
    print(json.dumps(dict(tool="mcp",name="lookup",arguments={"q":"blue"})))
elif "Independently review the proposed change" in turns[0]["content"]:
    if exe.with_suffix(".review_limit").exists():
        if exe.name == "claude":
            assert sys.argv[sys.argv.index("--output-format") + 1] == "json"
            print(json.dumps(dict(type="result", subtype="success", is_error=True,
                                  api_error_status=429, result="You've hit your session limit")))
        else:
            print("ERROR: usage_limit_reached", file=sys.stderr)
        sys.exit(1)
    verdict = exe.with_suffix(".verdict")
    answer = json.dumps(dict(approved=True,reason="Adds both operands.",revise=False))
    if verdict.exists() and not (exe.with_suffix(".accept").exists() and "right + left" in turns[-1]["content"]):
        answer = verdict.read_text()
    if exe.name == "claude":
        assert sys.argv[sys.argv.index("--output-format") + 1] == "json"
        assert sys.argv[sys.argv.index("--max-turns") + 1] == "2"
        schema = json.loads(sys.argv[sys.argv.index("--json-schema") + 1])
        assert set(schema["required"]) == {"approved", "reason", "revise"}
        assert schema["additionalProperties"] is False
        event = exe.with_suffix(".event")
        if event.exists():
            print(event.read_text())
        else:
            print(json.dumps(dict(type="result",subtype="success",is_error=False,
                                  result="Ignored extra text.",structured_output=json.loads(answer))))
    else:
        assert "--json-schema" not in sys.argv
        print(answer)
elif "verification" in json.loads(turns[-1]["content"]):
    print(json.dumps(dict(before="return left + right",after="return left + right\n\ndef multiply(left, right): return left * right")))
elif "original_failure" in turns[-1]["content"]:
    after="left + right"
    if exe.with_suffix(".revise").exists() and "reviewer_feedback" in turns[-1]["content"]:
        after="right + left"
    if exe.with_suffix(".long").exists():
        after += "".join(f"\n# change {i:02}" for i in range(40))
    print(json.dumps(dict(before="left - right",after=after)))
else:
    print(exe.name+" answered")
"""
            )
            exe.chmod(0o700)
        return bin_dir

    def handoff_fixture(self, *args):
        bins = self.mock_native_pair()
        (self.root / "maths.py").write_text("def add(left, right): return left - right\n")
        (self.root / "check.py").write_text("from maths import add\nassert add(1,2)==3\n")
        (self.root / "local.py").write_text("from maths import add\nassert add(3,4)==7, 'local-only'\n")
        m, p, ask = self.interactive("--file", "maths.py", "--test", "check.py",
                                     "--guard", "local.py", *args, columns=84)
        ask()
        return bins, m, p, ask

    def discussion_fixture(self, *args):
        (self.root / "maths.py").write_text("def add(left, right): return left - right\n")
        (self.root / "test_maths.py").write_text("from maths import add\nassert add(1,2)==3\n")
        for args_git in (["init", "-q"], ["add", "--", "maths.py", "test_maths.py"]):
            subprocess.run(["git", *args_git], cwd=self.root, env=self.env, check=True)
        bins = self.mock_native_pair()
        (bins / "git").symlink_to(shutil.which("git"))
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        m, p, ask = self.interactive(*args, columns=68)
        ask()
        return bins, m, p, ask

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_conversational_review_carries_the_decision_and_a_draft(self):
        bins, m, p, ask = self.discussion_fixture()
        query = "working on maths.py. should we add both numbers?"
        decision = "yeah keep the same signature, always add both"
        ask(query)
        ask(decision)
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 2)
        hold = bins / "codex.hold"
        hold.touch()
        self.wizard(m, b"ok go ahead and have someone else double check it too\r", "Building a fix")
        live = self.wizard(m, b"who's working on what?\r", "waiting")
        self.assertIn(b"Builder", live)
        self.assertNotIn(b"/jobs", live)
        draft = "why does this work?"
        self.wizard(m, (draft + "\r").encode(), "Draft saved")
        self.wizard(m, b"/apply\r", "Input ignored")
        hold.unlink()
        result = self.wizard(m, b"", draft)
        self.assertIn(b"Change ready", result)
        self.assertIn(b"Reviewer", result)
        self.assertNotIn(b"/jobs", result)
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        calls = [json.loads(line) for line in (bins / "requests").read_text().splitlines()]
        self.assertEqual([name for name, _ in calls], ["codex"] * 4)
        payloads = [json.loads(messages[-1]["content"]) for _, messages in calls]
        for data in payloads[:2]:
            self.assertIn("left - right", data["discussion_file"]["text"])
        for data in payloads[2:]:
            self.assertEqual(data["file"]["path"], "maths.py")
            self.assertEqual(data["session_goal"], query)
            self.assertEqual(data["recent_instruction"], decision)
            self.assertEqual(data["active_decisions"][0]["text"], decision)
        self.assertIn("left + right", payloads[-1]["proposed_change"])
        os.write(m, b"\r")
        ask(wait_for="codex answered")
        _, messages = json.loads((bins / "requests").read_text().splitlines()[-1])
        sent = json.loads(messages[-1]["content"])
        self.assertEqual(sent["task"], draft)
        self.assertIn("left + right", sent["proposed_change"])
        self.assertIn("Adds both operands.", ask("what did the reviewer say?"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 5)
        self.assertIn("codex answered", ask("yes"))
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        self.assertIn("Applied", ask("yes, apply it"))
        self.assertIn("left + right", (self.root / "maths.py").read_text())
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_conversational_review_explicit_and_automatic(self):
        bins, m, p, ask = self.discussion_fixture()
        self.assertIn("Which file", ask("go ahead and have someone else review it"))
        self.assertFalse((bins / "requests").exists())
        reply = ask("ok can u fix maths.py with a swarm")
        self.assertIn("Apply this change?", reply)
        self.assertNotIn("/apply", reply)
        self.assertIn("No pending changes", ask("n"))
        complex_fix = "fix maths.py and cover the edge cases"
        solo = ask(complex_fix)
        self.assertIn("Apply this change?", solo)
        self.assertNotIn("Reviewer", solo)
        ask("no")
        self.assertIn("Auto review", ask("/swarm auto"))
        self.assertIn("codex answered", ask("should we fix maths.py and change the API?"))
        self.assertIn("Apply this change?", ask("fix maths.py"))
        ask("no")
        self.assertIn("Apply this change?", ask(complex_fix))
        self.assertIn("Pending change kept", ask("/clear"))
        self.assertIn("pending edits kept", ask("/clear chat"))
        self.assertIn("No pending changes", ask("/discard"))
        ask("/clear")
        solo = ask(complex_fix)
        self.assertIn("Apply this change?", solo)
        self.assertNotIn("Reviewer", solo)
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 8)
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_feature_from_chat_with_green_tests_and_a_saved_review(self):
        bins, m, p, ask = self.discussion_fixture("--session", "green")
        path = self.root / "maths.py"
        before = "def add(left, right): return left + right\n"
        path.write_text(before)
        ask("working on maths.py. what is there?")
        ask("keep all existing functions")
        msg = "ok can u add a multiply function to maths.py and have someone else double check it too"
        review = ask(msg)
        for part in ["Builder", "Reviewer", "Existing tests also passed before", "multiply", "Apply this change?"]:
            self.assertIn(part, review)
        self.assertEqual(path.read_text(), before)
        log = bins / "requests"
        calls = [json.loads(line) for line in log.read_text().splitlines()]
        self.assertEqual(len(calls), 4)
        for _, messages in calls[-2:]:
            data = json.loads(messages[-1]["content"])
            self.assertIn("already passed", data["verification"])
            self.assertNotIn("original_failure", data)
            self.assertEqual(data["recent_instruction"], "keep all existing functions")
        self.quit(m, p)
        m, p, ask = self.interactive("--resume", "green", columns=84)
        ask()
        for question in ["what did the reviewer say?", "show me the review"]:
            self.assertIn("Adds both operands.", ask(question))
        self.assertIn("multiply", ask("show the diff"))
        self.assertIn("Applied", ask("yes"))
        self.assertIn("def multiply", path.read_text())
        self.assertIn("Adds both operands.", ask("what did the reviewer say?"))
        self.assertEqual(len(log.read_text().splitlines()), 4)
        self.assertIn("codex answered", ask("what about -1?"))
        self.assertNotIn("Adds both operands.", log.read_text())
        ask("/clear")
        self.assertIn("No saved review", ask("what did the reviewer say?"))
        self.assertEqual(len(log.read_text().splitlines()), 5)
        self.quit(m, p)

    def test_conversation_without_tests_is_explicit_and_needs_approval(self):
        bins, m, p, ask = self.discussion_fixture()
        (self.root / "test_maths.py").unlink()
        path = self.root / "maths.py"
        before = "def add(left, right): return left + right\n"
        path.write_text(before)
        self.assertIn("codex answered", ask("should we add a multiply function to maths.py?"))
        self.assertIn("codex answered", ask("add a multiply function to maths.py, no code yet"))
        self.assertIn("codex answered", ask("working on maths.py. what is there?"))
        result = ask("add a multiply function")
        self.assertIn("Untested change", result)
        self.assertNotIn("passed", result)
        self.assertNotIn("Reviewer", result)
        self.assertIn("multiply", result)
        self.assertEqual(path.read_text(), before)
        ask("no")
        result = ask("use a swarm to add a multiply function to maths.py")
        self.assertIn("Reviewer", result)
        self.assertIn("Untested change", result)
        self.assertNotIn("passed", result)
        self.assertEqual(path.read_text(), before)
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 6)
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_handoff_backup_only_retries_exhausted_phase(self):
        for phase, expected in [("review_limit", ["codex", "codex", "claude"]),
                                ("review_limit", ["claude", "claude", "codex"]),
                                ("mode", ["codex", "claude", "claude"])]:
            primary, backup = expected[0], expected[-1]
            with self.subTest(phase=phase, primary=primary):
                case = Terminal()
                case.setUp()
                self.addCleanup(case.doCleanups)
                args = ("--model", "cli:claude") if primary == "claude" else ()
                bins, m, p, ask = case.handoff_fixture("--backup", "auto", *args)
                (bins / (primary + "." + phase)).write_text("quota")
                result = ask("can u fix maths.py and get a second opinion")
                self.assertIn("usage limit", result)
                self.assertIn("Apply this change?", result)
                self.assertIn(backup.title(), result)
                self.assertIn(backup.title(), ask("what did the reviewer say?"))
                log = (bins / "requests").read_text()
                calls = [json.loads(line) for line in log.splitlines()]
                self.assertEqual([n for n, _ in calls], expected)
                self.assertNotIn("local-only", log)
                self.assertNotIn("local.py", log)
                self.assertIn("left + right", calls[-1][1][-1]["content"])
                if phase == "review_limit":
                    self.assertEqual(calls[1][1][-1], calls[2][1][-1])
                self.assertIn("left - right", (case.root / "maths.py").read_text())
                self.assertIn("Applied", ask("apply it"))
                self.assertIn(backup + " answered", ask("which files changed?"))
                case.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_review_pause_is_not_an_approval_even_after_restart(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        bins, m, p, ask = self.handoff_fixture("--session", "pause", "--backup", "off")
        limit = bins / "codex.review_limit"
        limit.touch()
        result = ask("fix maths.py with a swarm")
        self.assertIn("Review paused", result)
        self.assertNotIn("Apply this change?", result)
        self.assertIn("No pending", ask("apply it"))
        self.quit(m, p)
        m, p, ask = self.interactive("--resume", "pause", columns=84)
        self.assertIn("retry review", ask())
        self.assertIn("left + right", ask("show me the diff"))
        self.assertIn("No pending", ask("/check pending"))
        self.assertIn("No pending", ask("apply it"))
        limit.unlink()
        check = self.root / "local.py"
        original = check.read_text()
        check.write_text(original + "# new check\n")
        self.assertIn("changed", ask("retry review"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 2)
        check.write_text(original)
        self.assertIn("Apply this change?", ask("retry review"))
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        self.assertIn("Applied", ask("yes"))
        log = (bins / "requests").read_text()
        self.assertEqual(len(log.splitlines()), 3)
        self.assertNotIn("local-only", log)
        self.assertEqual(log.count("original_failure"), 1)
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_named_review_stays_pinned_when_rate_limited(self):
        bins, m, p, ask = self.handoff_fixture("--backup", "auto")
        limit = bins / "claude.review_limit"
        limit.touch()
        self.assertIn("Review paused", ask("use a swarm with Codex and Claude to fix addition"))
        limit.unlink()
        self.assertIn("Apply this change?", ask("retry the review"))
        log = (bins / "requests").read_text()
        self.assertEqual([json.loads(line)[0] for line in log.splitlines()], ["codex", "claude", "claude"])
        self.assertNotIn("local-only", log)
        ask("no")
        self.assertIn("No saved review", ask("what did the reviewer say?"))
        self.quit(m, p)

    def test_conversational_review_excludes_other_accounts_guards_and_replies(self):
        bins, m, p, ask = self.discussion_fixture("--test", "add.rs", "--guard", "test_maths.py")
        self.assertIn("double check it", ask("working on maths.py. repeat the example"))
        self.assertIn("claude answered", ask("@claude any thoughts?"))
        self.assertIn("codex answered", ask("can you explain that?"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 3)
        calls = [json.loads(line) for line in (bins / "requests").read_text().splitlines()]
        self.assertNotIn("left - right", str(calls[1]))
        self.assertNotIn("computer tool", str(calls[0]))
        self.assertNotIn("assert add", str(calls))
        self.assertIn("Which file", ask("/clear") + ask("go ahead and have someone else review it"))
        self.assertIn("codex answered", ask("look at test_maths.py"))
        (self.root / "maths.py").write_text("password = 'local-only'\n")
        self.assertIn("safely", ask("working on maths.py"))
        self.assertNotIn("local-only", (bins / "requests").read_text())
        self.assertIn("codex answered", ask("hello"))
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_plain_language_swarm_hands_off_verified_patch_once(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        bins, m, p, ask = self.handoff_fixture("--goal", "Keep the signature")
        reply = ask("Use a swarm with Codex and Claude to fix addition")
        for label in ("Builder", "Codex", "1 assertion", "Reviewer", "Claude",
                      "Adds both operands.", "Apply this change?"):
            self.assertIn(label, reply)
        self.assertNotIn("unittest cases 0", reply)
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        turns = [json.loads(line) for line in (bins / "requests").read_text().splitlines()]
        self.assertEqual([name for name, _ in turns], ["codex", "claude"])
        for _, messages in turns:
            data = json.loads(messages[-1]["content"])
            self.assertEqual(data["task"], "fix addition")
            self.assertEqual(data["session_goal"], "Keep the signature")
            self.assertNotIn("local-only", str(messages))
            self.assertNotIn("local.py", str(messages))
        self.assertIn("left + right", data["proposed_change"])
        self.assertNotIn("original_failure", data)
        self.assertNotIn("\x1b", data["proposed_change"])
        detail = ask("/jobs 1")
        self.assertIn("left + right", detail)
        for output in (reply, detail):
            self.assertRegex(output, r"\x1b\[48;5;52m[^\r\n]*left - right")
            self.assertRegex(output, r"\x1b\[48;5;22m[^\r\n]*left \+ right")
        self.assertIn("Adds both operands.", ask("/jobs 2"))
        ask("apply it")
        self.assertIn("left + right", (self.root / "maths.py").read_text())
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_conversational_review_confirmation_is_local_and_stale_safe(self):
        bins, m, p, ask = self.handoff_fixture()
        self.assertIn("Apply this change?", ask("ok can u fix maths.py with a swarm"))
        self.wizard(m, b"\x1b[200~yes\x1b[201~\r", "Pasted reply")
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        (self.root / "maths.py").write_text("# in progress\n")
        os.write(m, b"\r")
        self.assertIn("maths.py changed", ask(wait_for="maths.py changed"))
        self.assertEqual((self.root / "maths.py").read_text(), "# in progress\n")
        ask("discard it")
        (self.root / "maths.py").write_text("def add(left, right): return left - right\n")
        ask("fix maths.py with a swarm")
        self.assertIn("Applied", ask("y"))
        self.assertIn("left + right", (self.root / "maths.py").read_text())
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 4)
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_conversational_review_one_revision_retested_and_reviewed(self):
        bins, m, p, ask = self.handoff_fixture()
        (bins / "codex.verdict").write_text(json.dumps({
            "approved": False, "revise": True, "reason": "The right operand must appear first."
        }))
        request = "fix addition putting the right operand first with a swarm"
        repeated = ask(request)
        self.assertIn("repeated the rejected change", repeated)
        self.assertNotIn("Apply this change?", repeated)
        self.assertIn("No pending", ask("/diff"))
        (bins / "codex.revise").touch()
        (bins / "codex.accept").touch()
        reply = ask(request)
        self.assertIn("Reviewer → Builder", reply)
        self.assertIn("Apply this change?", reply)
        self.assertEqual(reply.count("1 assertion · 1 guard passed"), 2)
        calls = [json.loads(line) for line in (bins / "requests").read_text().splitlines()]
        self.assertEqual(len(calls), 7)
        self.assertNotIn("local-only", str(calls))
        data = [json.loads(messages[-1]["content"]) for _, messages in calls[-4:]]
        self.assertIn("left + right", data[1]["proposed_change"])
        self.assertIn("right operand", data[2]["retry"]["reviewer_feedback"])
        self.assertIn("right + left", data[3]["proposed_change"])
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        self.assertIn("Applied", ask("yes"))
        self.assertIn("right + left", (self.root / "maths.py").read_text())
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_conversational_review_veto_is_bounded_and_private(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        bins, m, p, ask = self.handoff_fixture()
        note = json.dumps({"approved": False, "revise": True, "reason": "Private review note."})
        (bins / "codex.verdict").write_text(note)
        (bins / "claude.verdict").write_text(note)
        (bins / "codex.revise").touch()
        self.assertIn("Review blocked", ask("use a swarm with Codex and Claude to fix addition"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 2)
        self.assertIn("Review blocked", ask("fix addition with a swarm"))
        calls = (bins / "requests").read_text().splitlines()
        self.assertEqual(len(calls), 6)
        self.assertEqual([i for i, line in enumerate(calls) if 'Private review note.' in line], [4])
        self.assertIn("No pending", ask("/diff"))
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_conversational_review_can_expand_long_changes(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        bins, m, p, ask = self.handoff_fixture()
        (bins / "codex.long").touch()
        termios.tcsetwinsize(m, (24, 56))
        preview = ask("ok can u fix maths.py with a swarm")
        self.assertIn("more changed lines", preview)
        self.assertIn("show the diff", preview)
        self.assertNotIn("change 19", preview)
        self.assertIn("\x1b[48;5;22m", preview)
        self.assertIn("change 39", preview)
        review = json.loads((bins / "requests").read_text().splitlines()[-1])[1]
        self.assertIn("change 19", json.loads(review[-1]["content"])["proposed_change"])
        full = ask("show the diff")
        self.assertIn("change 19", full)
        self.assertRegex(full, r"\x1b\[48;5;22m[^\r\n]*change 19")
        self.assertNotIn("more changed lines", full)
        self.assertIn("Applied", ask("yes"))
        self.assertIn("change 19", (self.root / "maths.py").read_text())
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 2)
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin" and os.getenv("TC_SLOW_TESTS") == "1",
                         "long macOS terminal test")
    def test_conversational_review_120_turns_with_restarts_and_quota(self):
        bins, m, p, ask = self.handoff_fixture("--session", "long", "--context", "lean",
                                              "--backup", "auto")
        goal = "Repair arithmetic without changing callers"
        rule = "Keep the original function name and argument order"
        for i in range(1, 121):
            if i in (34, 72, 110):
                self.quit(m, p)
                m, p, ask = self.interactive("--resume", "long", columns=68)
                ask()
            if i == 66:
                (bins / "codex.mode").write_text("quota")
            line = {1: goal, 17: rule, 120: "Use addition in the current module"}.get(
                i, f"explain the arithmetic example numbered {i}"
            )
            self.assertIn("claude answered" if i >= 66 else "codex answered", ask(line))
        self.assertIn("Apply this change?", ask("go ahead and have someone else review it"))
        calls = [json.loads(line) for line in (bins / "requests").read_text().splitlines()]
        self.assertEqual(len(calls), 123)
        self.assertEqual([n for n, _ in calls[65:67]], ["codex", "claude"])
        backup = calls[66][1]
        self.assertEqual([message["role"] for message in backup], ["system", "user"])
        self.assertEqual(json.loads(backup[-1]["content"])["recent_instruction"],
                         "explain the arithmetic example numbered 65")
        self.assertNotIn("codex answered", str(backup))
        self.assertNotIn("local-only", str(calls))
        for name, messages in calls[-2:]:
            self.assertEqual(name, "claude")
            data = json.loads(messages[-1]["content"])
            self.assertEqual(data["session_goal"], goal)
            self.assertEqual(data["active_decisions"][0]["text"], rule)
            self.assertEqual(data["recent_instruction"], "Use addition in the current module")
            self.assertNotIn("numbered 119", str(messages))
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_plain_language_swarm_blocks_rejected_or_invalid_reviews(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        bins, m, p, ask = self.handoff_fixture()
        for response, message in [('{"approved":false,"reason":"Missing case"}', "Missing case"),
                                  ('Looks good', 'invalid verdict')]:
            (bins / "codex.verdict").write_text(response)
            reply = ask("Fix addition using a swarm.")
            self.assertIn(message, reply)
            self.assertNotIn("Apply this change?", reply)
            self.assertIn("failed", ask("/jobs 2"))
            if message == "invalid verdict":
                self.assertIn("Review required", ask("/diff"))
                self.assertIn("No pending approval", ask("apply it"))
                ask("discard it")
            self.assertIn("No pending", ask("/diff"))
        (self.root / "local.py").write_text("from maths import add\nassert add(3,4)==8\n")
        self.assertIn("failed a local guard", ask("Fix addition using a swarm."))
        self.assertIn("skipped", ask("/jobs 2"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 5)
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_malformed_review_can_only_retry_the_saved_diff(self):
        self.env["TOTEMCLI_PERMISSIONS"] = "auto"
        bins, m, p, ask = self.handoff_fixture("--session", "invalid", "--backup", "auto")
        event = bins / "claude.event"
        ok = dict(approved=True, reason="Both operands are added.", revise=False)
        # A positive answer in the display text cannot replace a structured verdict.
        envelope = dict(type="result", subtype="success", is_error=False, result=json.dumps(ok))
        event.write_text(json.dumps(envelope))
        task = "use a swarm with Codex and Claude to fix addition"
        self.assertIn("invalid verdict", ask(task))
        self.assertIn("No pending approval", ask("/apply"))
        self.quit(m, p)
        m, p, ask = self.interactive("--resume", "invalid", columns=84)
        self.assertIn("retry review", ask())
        self.assertIn("left + right", ask("show the diff"))
        mode = bins / "claude.mode"
        mode.write_text("auth")
        self.assertIn("reviewer unavailable", ask("retry review"))
        mode.unlink()
        for change in [dict(is_error=True), dict(subtype="error"), dict(type="assistant"),
                       dict(structured_output=[True, "yes", False]),
                       dict(structured_output={**ok, "revise": True})]:
            event.write_text(json.dumps({**envelope, "structured_output": ok, **change}))
            self.assertIn("invalid verdict", ask("retry review"))
            self.assertIn("No pending approval", ask("apply it"))
        event.unlink()
        reply = ask("retry review")
        self.assertIn("Apply this change?", reply)
        self.assertNotIn("Ignored extra text", reply)
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        rows = [json.loads(line) for line in (bins / "requests").read_text().splitlines()]
        self.assertEqual([name for name, _ in rows], ["codex"] + ["claude"] * 8)
        self.assertEqual(len({json.loads(msgs[-1]["content"])["proposed_change"] for _, msgs in rows[1:]}), 1)
        self.assertNotIn("local-only", str(rows))
        self.assertIn("Applied", ask("yes"))
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_plain_language_swarm_discovers_files_and_stops_queued_review(self):
        bins, m, p, ask = self.discussion_fixture()
        (bins / "codex.hold").touch()
        intro = self.wizard(m, b"Use a swarm with Codex and Claude to fix maths\r", "Building a fix")
        live = self.wizard(m, b"/jobs\r", "waiting")
        self.assertIn(b"test_maths.py", intro)
        self.assertIn(b"Reviewer", live)
        self.wizard(m, b"/stop 2\r", "Stopping @claude")
        (bins / "codex.hold").unlink()
        self.assertIn("Review blocked", ask(wait_for="Review blocked"))
        self.assertIn("stopped", ask("/jobs 2"))
        self.assertIn("No pending", ask("/diff"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 1)
        self.quit(m, p)

    def test_summon_plain_english_followup_uses_only_user_task(self):
        m, p, ask = self.interactive()
        ask()
        intent = "ok summon an agent for this task to work in parallel"
        self.wizard(m, (intent + "\r").encode(), "What should the agents work on?")
        self.assertFalse(self.server.calls)
        self.assertIn("Summoning 2", ask("check cache keys"))
        self.assertEqual(len(self.server.calls), 2)
        ask("implement a bounded cache")
        reply = ask(intent)
        for label in ("Summoning 2", "@builder", "@reviewer", "implement a bounded cache"):
            self.assertIn(label, reply)
        self.assertEqual(len(self.server.calls), 5)
        for _, body in self.server.calls[-2:]:
            turn = json.loads(body["messages"][-1]["content"])
            self.assertEqual(turn["task"], "implement a bounded cache")
        self.assertIn("done", ask("/jobs"))
        self.assertIn("No parallel jobs", (ask("/clear") + ask("/jobs")))
        self.assertEqual(len(self.server.calls), 5)
        self.quit(m, p)

    def test_summon_named_split_appears_under_correct_agent_and_stays_private(self):
        bins = self.mock_native_pair()
        m, p, ask = self.interactive("--session", "split")
        ask()
        result = ask("/summon @codex implement pagination | @claude review cursor limits")
        for text in ("Codex agent", "Claude agent", "└ implement pagination", "└ review cursor limits"):
            self.assertIn(text, result)
        calls = dict(json.loads(row) for row in (bins / "requests").read_text().splitlines())
        self.assertEqual(set(calls), {"codex", "claude"})
        for n, name, own, other in [(1, "codex", "implement pagination", "review cursor limits"),
                                     (2, "claude", "review cursor limits", "implement pagination")]:
            self.assertEqual(json.loads(calls[name][-1]["content"])["task"], own)
            self.assertNotIn(other, str(calls[name]))
            for selector in (str(n), "@" + name):
                view = ask("/jobs " + selector)
                self.assertIn(name + " answered", view)
                self.assertIn(own, view)
                self.assertNotIn(other, view)
        self.assertIn("no longer running", ask("/stop @codex"))
        self.assertIn("Choose a worker", ask("/jobs 9"))
        self.assertIn("Cleared the job list", ask("/jobs clear"))
        self.assertIn("No parallel jobs", ask("/jobs"))
        self.assertIn("distinct", ask("/summon @claude review | @claude repeat"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 2)
        self.quit(m, p)
        checkpoint = (self.root.parent / ".totemcode/split.json").read_text()
        for token in ("implement pagination", "claude answered", "review cursor limits"):
            self.assertNotIn(token, checkpoint)

    def test_summon_live_controls_stop_only_the_selected_cli(self):
        self.check_live_controls(styled=False)

    def test_conversation_live_controls_clear_the_status_before_jobs(self):
        self.env.pop("NO_COLOR")
        self.check_live_controls(styled=True)

    def check_live_controls(self, styled):
        bins = self.mock_native_pair()
        for name in ("codex", "claude"):
            exe = bins / name
            exe.write_text(f"#!{sys.executable}\n" + """
import os,sys,time
from pathlib import Path
sys.stdin.read()
path=Path(sys.argv[0])
path.with_suffix(".started").write_text(str(os.getpid()))
for _ in range(600):
    if path.with_suffix(".finish").exists():
        break
    time.sleep(.02)
print(path.name+" finished")
""")
        m, p, ask = self.interactive(columns=99)
        ask()
        self.wizard(m, b"ok can u ask codex and claude to review this patch\r",
                    "@codex  @claude" if styled else "/stop N")
        deadline = time.monotonic() + 3
        while len(list(bins.glob("*.started"))) != 2:
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.01)
        live = self.wizard(m, b"/jobs\r", "Claude\x1b[0m" if styled else "Claude agent")
        if styled:
            self.assertIn(b"\r\x1b[2K  Task", live)
            self.assertIn(b"\x1b[1mCodex\x1b[0m", live)
        else:
            self.assertIn(b"Codex agent", live)
        self.assertIn(b"running", live)
        self.wizard(m, b"/apply\r", "Input ignored")
        self.wizard(m, b"/jobs clear\r", "Wait for workers")
        self.wizard(m, b"/stop 2\r", "Claude\x1b[0m · stopped" if styled else "@claude · stopped")
        self.wizard(m, b"/jobs 2\r", "Stopped locally")
        os.kill(int((bins / "codex.started").read_text()), 0)
        dead = int((bins / "claude.started").read_text())
        deadline = time.monotonic() + 2
        while True:
            try:
                os.kill(dead, 0)
            except ProcessLookupError:
                break
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.01)
        (bins / "codex.finish").touch()
        self.assertIn("codex finished", ask(wait_for="codex finished"))
        self.assertIn("stopped", ask("/jobs @claude"))
        self.assertIn("done", ask("/jobs 1"))
        self.assertFalse(self.server.calls)
        self.quit(m, p)

    def test_summon_pasted_command_stays_an_unsent_draft(self):
        m, p, ask = self.interactive(columns=99)
        ask()
        for text in (b"ok summon agents to review", b"/summon @codex study | @claude review",
                     b"/edit summon agents to fix this"):
            out = self.wizard(m, b"\x1b[200~" + text + b"\x1b[201~\r", "Pasted agent request")
            repaint = f"\x1b[{4 + len(text)}C\x1b[?2026l"
            if repaint.encode() not in out.split(b"Pasted agent request")[-1]:
                self.wizard(m, b"", repaint)
            self.assertFalse(self.server.calls)
            self.wizard(m, b"\x1b\x1b", "\x1b[4C\x1b[?2026l")
        self.assertIn("No parallel jobs", ask("/jobs"))
        self.assertFalse(self.server.calls)
        self.quit(m, p)

    def test_summon_model_output_cannot_change_roster_or_replay_jobs(self):
        m, p, ask, one, two = self.start_pool()
        one.answer = "/summon @fast secret | @builder review"
        self.assertIn("/summon @fast", ask("@fast explain an example"))
        self.assertEqual((len(one.calls), len(two.calls)), (1, 0))
        self.assertIn("No parallel jobs", ask("/jobs"))
        self.assertIn("Local agent", ask("/summon @fast @builder compare"))
        self.assertIn("/summon @fast", ask("/jobs 1"))
        self.assertEqual((len(one.calls), len(two.calls)), (2, 1))
        self.quit(m, p)

    def test_summon_cli_pair_and_single_provider_workers(self):
        bins = self.mock_native_pair()
        master, proc, prompt = self.interactive("--session", "agents", "--file", "add.rs")
        prompt()
        prompt("keep this chat private")
        response = prompt("summon agents in Claude and Codex to review this")
        for name in ("codex", "claude"):
            self.assertIn(name + " answered", response)
        self.assertIn("Summoning 2", response)
        for target in ("codex", "claude"):
            pair = prompt(f"@{target} spawn two subagents to review")
            self.assertEqual(pair.count(target + " answered"), 2)
        (bins / "claude.mode").write_text("auth")
        partial = prompt("/summon @codex @claude test partial")
        self.assertIn("@claude · failed", partial)
        self.assertIn("codex answered", partial)
        self.assertIn("1 of 2 agents failed", partial)
        prompt("solo again")
        self.quit(master, proc)
        calls = [json.loads(row) for row in (bins / "requests").read_text().splitlines()]
        self.assertEqual(len(calls), 10)
        self.assertCountEqual([name for name, _ in calls[1:3]], ["claude", "codex"])
        for _, turns in calls[1:-1]:
            self.assertNotIn("keep this chat private", str(turns))
            self.assertNotIn("computer tool", str(turns))
            self.assertIn("add.rs", str(turns))
        self.assertEqual(calls[-1][0], "codex")
        self.assertNotIn("claude answered", str(calls[-1]))
        self.assertFalse(self.server.calls)

    def test_summon_http_concurrency_roles_and_one_turn_memory(self):
        self.server.pair = threading.Barrier(2)
        master, proc, prompt = self.interactive()
        prompt()
        reply = prompt("Summon agents to check boundaries")
        self.assertIn("@builder", reply)
        self.assertIn("@reviewer", reply)
        self.assertEqual(len(self.server.calls), 2)
        system = set()
        for _, body in self.server.calls:
            self.assertEqual(body["model"], "personal")
            roles = body["messages"]
            system.add(roles[0]["content"])
            self.assertEqual(json.loads(roles[-1]["content"])["task"], "check boundaries")
        self.assertEqual(len(system), 2)
        prompt("summarize")
        self.assertEqual(len(self.server.calls), 3)
        self.assertIn("@reviewer", str(self.server.calls[-1]))
        self.assertIn("Unknown profile", prompt("/summon @rust @unavailable check this"))
        self.assertIn("one and four", prompt("spawn 8 subagents to test"))
        self.assertEqual(len(self.server.calls), 3)
        self.quit(master, proc)

    def test_summon_keeps_missing_task_as_an_unsent_draft(self):
        self.env.pop("NO_COLOR")
        master, proc, prompt = self.interactive(columns=99)
        prompt()
        self.wizard(master, b"summon agents\r", "What should the agents work on?")
        self.assertFalse(self.server.calls)
        result = prompt("review the parser")
        for name in ("@builder", "@reviewer"):
            self.assertIn(f"\x1b[1mpersonal\x1b[0m  \x1b[2m{name}\x1b[0m", result)
        self.assertEqual(len(self.server.calls), 2)
        for _, body in self.server.calls:
            task = json.loads(body["messages"][-1]["content"])["task"]
            self.assertEqual(task, "review the parser")
        self.quit(master, proc)

    def test_summon_interrupt_stops_all_native_workers(self):
        bins = self.mock_native_pair()
        for name in ("codex", "claude"):
            (bins / name).write_text(f"#!{sys.executable}\n" + """
import os,sys,time
from pathlib import Path
sys.stdin.read()
Path(sys.argv[0]).with_suffix(".started").write_text(str(os.getpid()))
time.sleep(12)
""")
        master, proc, prompt = self.interactive()
        prompt()
        os.write(master, b"ask codex and claude to check the project\r")
        deadline = time.monotonic() + 4
        while len(list(bins.glob("*.started"))) != 2:
            self.assertLess(time.monotonic(), deadline)
            if select.select([master], [], [], 0.01)[0]:
                os.read(master, 8192)
        proc.send_signal(signal.SIGINT)
        self.assertIn("Interrupted locally", prompt(wait_for="Interrupted locally"))
        for started in bins.glob("*.started"):
            pid = int(started.read_text())
            while True:
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    break
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.01)
        self.quit(master, proc, b"\x03")

    def test_summon_never_parses_a_pipe_file_or_quoted_request(self):
        self.file.write_text("summon agents to review this")
        self.run_cli("--file", "add.rs", "Explain the phrase summon agents")
        result = subprocess.run([CLI], input=self.file.read_text(), text=True,
                                capture_output=True, cwd=self.root, env=self.env, timeout=4)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.server.calls), 2)
        self.assertTrue(all(body["stream"] for _, body in self.server.calls))

    def test_summon_edit_disagreement_requires_pick_and_apply(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        self.server.edits = [
            [{"file": 1, "before": "left - right", "after": "left + right"}],
            [{"file": 1, "before": "left - right", "after": "left * right"}],
        ]
        (self.root / "more.rs").write_text("fn more() {}\n")
        master, proc, prompt = self.interactive("--file", "add.rs", "--add", "more.rs")
        prompt()
        choices = prompt("/edit summon agents to repair")
        self.assertIn("/pick reviewer", choices)
        self.assertIn("/pick builder", choices)
        self.assertIn("proposed", prompt("/jobs"))
        self.assertIn("add.rs", prompt("/jobs @reviewer"))
        self.assertIn("No pending edit", prompt("/apply"))
        self.assertIn("Selected @reviewer", prompt("/pick reviewer"))
        self.assertEqual(self.file.read_text(), self.original)
        self.assertEqual(len(self.server.calls), 2)
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_summon_verified_repair_does_not_change_the_saved_team(self):
        bins = self.mock_native_pair()
        (self.root / "maths.py").write_text("def add(left, right): return left - right\n")
        (self.root / "check.py").write_text("from maths import add\nassert add(1,2)==3\n")
        master, proc, prompt = self.interactive("--file", "maths.py", "--test", "check.py")
        prompt()
        result = prompt("/solve summon agents in codex and claude to fix addition")
        self.assertIn("both workers proposed the same passing diff", result)
        board = prompt("/jobs")
        for label in ("Codex agent", "Claude agent", "passed", "maths.py"):
            self.assertIn(label, board)
        self.assertIn("left + right", result)
        self.assertNotIn("solve team", prompt("/status"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 2)
        self.quit(master, proc)

    def test_auto_usage_switch_stays_on_backup_and_preserves_compact_context(self):
        bins = self.mock_native_pair()
        master, proc, prompt = self.interactive("--session", "auto", "--file", "add.rs")
        self.assertIn("auto backup → Claude Code", prompt())
        self.assertFalse((bins / "requests").exists())
        self.assertIn("codex answered", prompt("first goal"))
        prompt("omit this transcript")
        prompt("Always use plain records")
        prompt("latest instruction")
        (bins / "codex.mode").write_text("quota")
        reply = prompt("continue repair")
        self.assertIn("usage limit", reply)
        self.assertIn("claude answered", reply)
        requests = [json.loads(s) for s in (bins / "requests").read_text().splitlines()]
        self.assertEqual([n for n, _ in requests], ["codex"] * 5 + ["claude"])
        handoff = requests[-1][1]
        self.assertEqual(len(handoff), 2)
        self.assertNotIn("omit this transcript", str(handoff))
        for value in ("first goal", "plain records", "latest instruction", "continue repair", "add.rs"):
            self.assertIn(value, str(handoff))
        self.quit(master, proc)
        master, proc, prompt = self.interactive("--resume", "auto")
        self.assertIn("Claude Code", prompt())
        self.assertIn("claude answered", prompt("next task"))
        (bins / "claude.mode").write_text("quota")
        self.assertIn("No switch made", prompt("both limited"))
        self.quit(master, proc)
        requests = [json.loads(s) for s in (bins / "requests").read_text().splitlines()]
        self.assertEqual([n for n, _ in requests[6:]], ["claude", "claude"])
        self.assertFalse(self.server.calls)

    def test_auto_usage_switch_reverse_opt_out_and_script_boundary(self):
        bins = self.mock_native_pair()
        (bins / "claude.mode").write_text("quota")
        master, proc, prompt = self.interactive("--model", "cli:claude:sonnet")
        self.assertIn("auto backup → Codex CLI", prompt())
        self.assertIn("codex answered", prompt("switch other way"))
        prompt("/model cli:claude")
        self.assertIn("Backup off", prompt("/backup off"))
        self.assertIn("backup off", prompt("/default"))
        self.quit(master, proc)
        master, proc, prompt = self.interactive()
        self.assertNotIn("auto backup", prompt())
        self.assertIn("No switch made", prompt("stay on claude"))
        self.assertIn("auto → Codex CLI", prompt("/backup auto"))
        self.assertIn("codex answered", prompt("continue"))
        self.quit(master, proc)
        self.run_cli("--model", "cli:claude", "script", success=False)
        self.assertIn("codex answered", self.run_cli("--model", "cli:claude", "--backup", "auto", "retry"))
        requests = [json.loads(s)[0] for s in (bins / "requests").read_text().splitlines()]
        self.assertEqual(requests, ["claude","codex","claude","claude","codex","claude","claude","codex"])

    def test_auto_does_not_switch_on_auth_partial_context_quoted_text_or_pin(self):
        bins = self.mock_native_pair()
        master, proc, prompt = self.interactive()
        prompt()
        for case in ("quote", "auth", "partial", "context", "quota"):
            (bins / "codex.mode").write_text(case)
            reply = prompt("@codex pinned" if case == "quota" else "test " + case)
            self.assertNotIn("claude answered", reply)
        self.quit(master, proc)
        requests = [json.loads(s)[0] for s in (bins / "requests").read_text().splitlines()]
        self.assertEqual(requests, ["codex"] * 6)  # One same-worker context retry.

    def test_automatic_server_backup_is_confined_to_configured_models(self):
        self.server.limits = {"personal": (429, "rate_limit_exceeded")}
        master, proc, prompt = self.interactive()
        self.assertIn("auto backup → coder", prompt())
        self.assertIn("ok ✓", prompt("keep server context local"))
        self.assertEqual([p[1]["model"] for p in self.server.calls], ["personal", "coder"])
        self.assertNotIn("Keep this local", str(self.server.calls))
        self.quit(master, proc)
        self.env.pop("TOTEMCODE_AGENTS")
        master, proc, prompt = self.interactive()
        self.assertNotIn("auto backup →", prompt())
        self.assertIn("No switch made", prompt("no server alternative"))
        self.quit(master, proc)
        self.assertEqual(len(self.server.calls), 3)

    def test_auto_backup_respects_saved_off_with_model_in_shell(self):
        self.env["HOME"] = str(self.root.parent)
        self.server.limits = {"personal": (429, "rate_limit_exceeded")}
        master, proc, prompt = self.interactive()
        self.assertIn("auto backup", prompt())
        prompt("/backup off")
        prompt("/default")
        self.quit(master, proc)
        for args in ([], ["--model", "personal"]):
            master, proc, prompt = self.interactive(*args)
            self.assertNotIn("auto backup", prompt())
            self.assertIn("No switch made", prompt("stay here"))
            self.quit(master, proc)
        master, proc, prompt = self.interactive("--backup", "auto")
        self.assertIn("auto backup", prompt())
        self.assertIn("ok ✓", prompt("override once"))
        self.quit(master, proc)
        self.assertEqual([p[1]["model"] for p in self.server.calls], ["personal"] * 3 + ["coder"])

    def test_auto_backup_handles_early_provider_errors_only(self):
        quota = 'data: {"error":{"code":429}}\n\n'
        self.server.streams = {
            "early": quota,
            "late": 'data: {"choices":[{"delta":{"content":"partial"}}]}\n\n' + quota,
            "mixed": 'data: {"choices":[{"delta":{"content":"partial"}}],"error":{"code":429}}\n\n',
            "auth": 'data: {"error":{"code":401,"message":"quota exceeded"}}\n\n',
        }
        self.server.limits = {"json": (200, "insufficient_quota")}
        for model in ["early", "json", "late", "mixed", "auth"]:
            switch = model in ("early", "json")
            self.server.calls.clear()
            self.run_cli("--model", model, "--backup", "auto", "hello", success=switch)
            expected = [model, "coder"] if switch else [model]
            self.assertEqual([c[1]["model"] for c in self.server.calls], expected)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_auto_repair_switch_keeps_the_private_guard_local(self):
        bins = self.mock_native_pair()
        (bins / "codex.mode").write_text("quota")
        (self.root / "maths.py").write_text("def add(left,right):return left - right\n")
        (self.root / "test.py").write_text("from maths import add\nassert add(2,3)==5\n")
        (self.root / "private.py").write_text("from maths import add\nassert add(872,5)==877\n")
        master, proc, prompt = self.interactive(
            "--file", "maths.py", "--test", "test.py", "--guard", "private.py"
        )
        prompt()
        result = prompt("/solve Fix addition")
        self.assertIn("usage limit", result)
        self.assertIn("left + right", result)
        calls = (bins / "requests").read_text()
        self.assertNotIn("872", calls)
        self.assertNotIn("private.py", calls)
        self.assertEqual([json.loads(s)[0] for s in calls.splitlines()], ["codex", "claude"])
        self.assertIn("left - right", (self.root / "maths.py").read_text())
        self.quit(master, proc)

    def test_aws_connects_only_on_route_reuses_and_closes(self):
        self.env["HOME"] = str(self.root.parent)
        url = self.env.pop("TOTEMCODE_ROUTER_URL")
        self.env.pop("TOTEMCODE_AGENTS")
        connector = self.root.parent / ".local/share/totemcode/connect.sh"
        connector.parent.mkdir(parents=True)
        connector.write_text(
            "#!/bin/bash\n"
            'echo started >> "$HOME/starts"\n'
            "trap 'echo done > \"$HOME/closed\"' EXIT\n"
            f'export TOTEMCODE_ROUTER_URL="{url}"\n'
            "export TOTEMCODE_ROUTER_KEY=local-fixture\n"
            '"$@"\n'
        )
        connector.chmod(0o700)
        master, proc, prompt = self.interactive("--aws")
        self.assertIn("on demand", prompt())
        self.assertIn("ok ✓", prompt("solo"))
        self.assertFalse((self.root.parent / "starts").exists())
        self.assertIn("Opening private AWS", prompt("/route rust"))
        self.assertIn("@rust", prompt("/route rust again"))
        self.assertEqual(
            (self.root.parent / "starts").read_text().splitlines(), ["started"]
        )
        self.assertTrue(self.server.saw_fixture_auth)
        self.quit(master, proc)
        self.assertTrue((self.root.parent / "closed").exists())
        connector.write_text("#!/bin/bash\necho private-diagnostic >&2\nexit 1\n")
        master, proc, prompt = self.interactive("--aws")
        prompt()
        out = prompt("@auto fix")
        self.assertIn("AWS router unavailable", out)
        self.assertNotIn("private-diagnostic", out)
        self.assertIn("ok ✓", prompt("solo after outage"))
        self.quit(master, proc)
        self.assertEqual(
            [p for p, _ in self.server.calls],
            ["/v1/chat/completions", "/v1/route", "/v1/route", "/v1/chat/completions"],
        )

    def test_same_file_reopen_keeps_chat_and_extra_files(self):
        (self.root / "other.rs").write_text("pub const N: i32 = 1;")
        (self.root / "checks.rs").write_text("mod add;")
        master, proc, prompt = self.interactive(
            "--file", "add.rs", "--add", "other.rs", "--test", "checks.rs"
        )
        prompt()
        prompt("remember this")
        self.assertIn("kept conversation", prompt("/open ./add.rs"))
        self.assertIn("test · checks.rs", prompt("/status"))
        self.assertIn("editable · other.rs", prompt("/status"))
        prompt("next task")
        self.assertIn("remember this", str(self.server.calls[-1]))
        self.assertIn("cleared earlier chat", prompt("/open other.rs"))
        prompt("new context")
        messages = self.server.calls[-1][1]["messages"]
        self.assertEqual(len(messages), 2)
        self.assertEqual(
            json.loads(messages[-1]["content"])["session_goal"], "remember this"
        )
        prompt("/goal clear")
        prompt("fresh")
        self.assertNotIn("remember this", str(self.server.calls[-1]))
        self.quit(master, proc)

    def test_auto_fallback_is_opt_in_and_only_for_abstentions(self):
        self.server.choice = dict(agentId=None, abstained=True)
        self.run_cli("--fallback-solo", "--route", "preview")
        self.assertEqual(len(self.server.calls), 1)
        self.run_cli("--fallback-solo", "@auto solve this")
        self.assertEqual(self.server.calls[-1][1]["model"], "personal")
        self.server.choice = dict(agentId="missing", abstained=False)
        self.run_cli("--fallback-solo", "@auto stop", success=False)
        self.server.reject = 503
        self.run_cli("--fallback-solo", "@auto stop", success=False)
        self.assertEqual(
            [path for path, _ in self.server.calls].count("/v1/chat/completions"), 1
        )

    def test_memory_handoff_and_replacement_after_resume(self):
        self.env["HOME"] = str(self.root.parent)
        master, proc, prompt = self.interactive(
            "--session", "rules", "--context", "lean"
        )
        prompt()
        prompt("Build the formatter")
        prompt("Keep empty IDs as dashes")
        for n in range(10):
            prompt(f"Progress note {n}")
        self.assertIn("Turn 2", prompt("/memory"))
        self.quit(master, proc)
        master, proc, prompt = self.interactive("--resume", "rules")
        prompt()
        prompt("@rust check")
        self.assertNotIn("dashes", str(self.server.calls[-1]))
        prompt("/compact")
        prompt("/switch another")
        prompt("continue")
        self.assertIn("dashes", str(self.server.calls[-1]))
        prompt("/replace 2 Use zero for empty IDs")
        prompt("continue")
        self.assertNotIn("dashes", str(self.server.calls[-1]))
        self.assertIn("Use zero", str(self.server.calls[-1]))
        prompt("/forget 2")
        prompt("continue")
        self.assertNotIn("Use zero", str(self.server.calls[-1]))
        prompt("/decision No whitespace")
        prompt("/model other")
        prompt("continue")
        self.assertNotIn("No whitespace", str(self.server.calls[-1]))
        self.quit(master, proc)

    def test_saved_agent_context_and_explicit_router_fallback(self):
        self.env["HOME"] = str(self.root.parent)
        self.env.pop("TOTEMCODE_MODEL")
        self.env.pop("TOTEMCODE_AGENTS")
        master, proc, prompt = self.interactive("--model", "personal")
        prompt()
        prompt("/context deep")
        prompt("/backup spare")
        prompt("/fallback solo")
        self.assertIn("@auto", prompt("/default auto"))
        self.quit(master, proc)
        self.server.choice = dict(agentId=None, abstained=True)
        master, proc, prompt = self.interactive()
        start = prompt()
        for word in ("@auto", "deep", "spare", "fallback enabled"):
            self.assertIn(word, start)
        self.assertFalse(self.server.calls)
        prompt("ordinary")
        self.assertEqual(
            [p for p, _ in self.server.calls], ["/v1/route", "/v1/chat/completions"]
        )
        self.assertEqual(self.server.calls[-1][1]["model"], "personal")
        prompt("/default solo")
        self.quit(master, proc)
        master, proc, prompt = self.interactive()
        self.assertNotIn("@auto ·", prompt())
        prompt("solo")
        self.assertEqual(len(self.server.calls), 3)
        self.quit(master, proc)

    def test_limit_handoff_is_bounded_and_skips_transcript(self):
        self.env["HOME"] = str(self.root.parent)
        master, proc, prompt = self.interactive(
            "--session", "limits", "--backup", "spare"
        )
        prompt()
        prompt("first goal")
        prompt("do_not_send_transcript")
        prompt("Always preserve stable keys")
        prompt("latest instruction")
        self.server.limits = {"personal": (429, "rate_limit_exceeded")}
        self.assertIn("usage limit", prompt("continue"))
        _, payload = self.server.calls[-1]
        self.assertEqual(len(self.server.calls), 6)
        self.assertEqual(payload["model"], "spare")
        self.assertEqual(len(payload["messages"]), 2)
        self.assertNotIn("do_not_send_transcript", str(payload))
        for part in ["first goal", "stable keys", "latest instruction", "continue"]:
            self.assertIn(part, str(payload))
        self.quit(master, proc)
        master, proc, prompt = self.interactive("--resume", "limits")
        self.assertIn("spare", prompt())
        self.assertIn("Backup off", prompt("/backup"))
        prompt("next")
        self.assertEqual(self.server.calls[-1][1]["model"], "spare")
        self.quit(master, proc)

    def test_no_handoff_on_auth_pin_partial_or_ambiguous_failure(self):
        for model, status in [("personal", 401), ("personal", 503), ("coder", 429)]:
            self.server.limits = {model: (status, "rate_limit_exceeded")}
            self.run_cli(
                "--backup",
                "spare",
                "@rust fix" if model == "coder" else "fix",
                success=False,
            )
        self.run_cli(
            "--model", "incomplete", "--backup", "spare", "answer", success=False
        )
        self.assertEqual(len(self.server.calls), 4)
        self.assertNotIn("spare", str(self.server.calls))
        self.server.limits = {
            "personal": (400, "context_length_exceeded"),
            "spare": (429, "usage_limit_reached"),
        }
        self.run_cli("--backup", "spare", "answer", success=False)
        self.assertEqual(len(self.server.calls), 6)
        self.assertEqual(self.server.calls[-1][1]["model"], "spare")

    def test_import_lists_packages_and_untracked_dependencies(self):
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        pkg = self.root / "pkg"
        pkg.mkdir()
        for name in ("__init__", "alpha", "beta", "gamma", "legacy"):
            (pkg / (name + ".py")).write_text("v=1\n")
        (self.root / "main.py").write_text(
            '"""Description\nimport pkg.legacy\n"""\nimport pkg.alpha as a, pkg.beta\nfrom pkg import (\n gamma as g,\n)\n'
        )
        (pkg / "gamma.py").write_text("from .hidden import v\n")
        subprocess.run(["git", "add", "pkg", "main.py"], cwd=self.root, check=True)
        (pkg / "hidden.py").write_text("v='untracked sample'\n")
        self.run_cli("--file", "main.py", "--trace", "explain")
        data = json.loads(self.server.calls[-1][1]["messages"][-1]["content"])
        self.assertEqual(
            [f["path"] for f in data["related_files"]],
            ["pkg/__init__.py", "pkg/alpha.py", "pkg/beta.py", "pkg/gamma.py"],
        )
        self.assertNotIn("untracked sample", str(data))

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_large_project_keeps_forwarding_modules_read_only(self):
        for n in range(9):
            text = (
                f"from layer{n+1} import add\n"
                if n < 8
                else "def add(left,right):return left - right\n"
            )
            (self.root / f"layer{n}.py").write_text(text)
        (self.root / "checks.py").write_text(
            "from layer0 import add\nassert add(2,3)==5\n"
        )
        (self.root / "local.py").write_text(
            "from layer0 import add\nassert add(2345,2)==2347\n"
        )
        self.server.limits = {"personal": (429, "rate_limit_exceeded")}
        self.server.edits = [
            [dict(file=8, before="left - right", after="left + right")]
        ]
        diff = self.run_cli(
            "--project",
            "--test",
            "checks.py",
            "--guard",
            "local.py",
            "--backup",
            "spare",
            "fix",
        )
        self.assertIn("+++ b/layer8.py", diff)
        data = json.loads(self.server.calls[-1][1]["messages"][-1]["content"])
        self.assertEqual(len(data["files"]), 8)
        self.assertEqual(data["checks"][1]["path"], "layer0.py")
        self.assertEqual(len(self.server.calls), 2)
        self.assertNotIn("2345", str(self.server.calls))

    def test_rolling_history_and_durable_instructions(self):
        self.env["HOME"] = str(self.root.parent)
        master, proc, prompt = self.interactive(
            "--session", "memory", "--file", "add.rs"
        )
        prompt()
        prompt("Keep the public signature")
        for i in range(98):
            prompt(f"checkpoint {i}")
        prompt("Prefer addition")
        self.quit(master, proc)
        master, proc, prompt = self.interactive("--resume", "memory")
        prompt()
        self.assertIn("Prefer addition", prompt("/memory"))
        self.assertIn("+++ b/add.rs", prompt("/edit follow through"))
        data = json.loads(self.server.calls[-1][1]["messages"][-1]["content"])
        self.assertEqual(data["session_goal"], "Keep the public signature")
        self.assertEqual(data["recent_instruction"], "Prefer addition")
        prompt("/discard")
        prompt("@rust check")
        self.assertNotIn("Keep the public signature", str(self.server.calls[-1]))
        prompt("/goal No other edits")
        prompt("@rust check")
        self.assertIn("No other edits", str(self.server.calls[-1]))
        prompt("/model alternate")
        prompt("new worker")
        self.assertNotIn("No other edits", str(self.server.calls[-1]))
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_local_plan_trace_and_revalidated_fix(self):
        (self.root / "test_calc.py").write_text(
            "from calc import add\nassert add(2,3)==5\n"
        )
        (self.root / "calc.py").write_text(
            "from scale import FACTOR\ndef add(left,right): return (left - right)*FACTOR\n"
        )
        helper = self.root / "scale.py"
        helper.write_text("from config import FACTOR\n")
        (self.root / "config.py").write_text("FACTOR=1\n")
        subprocess.run(["git", "init", "-q"], cwd=self.root, env=self.env, check=True)
        subprocess.run(
            ["git", "add", "--", "test_calc.py", "calc.py", "scale.py", "config.py"],
            cwd=self.root,
            env=self.env,
            check=True,
        )
        plan = json.loads(self.run_cli("--plan", "repair calc"))
        self.assertEqual((plan["editable"], plan["test"]), ("calc.py", "test_calc.py"))
        self.assertEqual(plan["supporting"], ["scale.py", "config.py"])
        self.assertIn("config.py", self.run_cli("--file", "calc.py", "--trace"))
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("Proposed scope", prompt("/plan repair calc"))
        helper.write_text(helper.read_text() + "# external change\n")
        self.assertIn("scale.py changed", prompt("/fix"))
        self.quit(master, proc)
        self.assertFalse(self.server.calls)
        self.run_cli("--file", "calc.py", "--trace", "what does add do?")
        trace = json.loads(self.server.calls[-1][1]["messages"][-1]["content"])
        self.assertEqual(
            [f["path"] for f in trace["related_files"]], ["scale.py", "config.py"]
        )
        self.assertIn("+++ b/calc.py", self.run_cli("--fix", "repair calc"))
        self.assertEqual(len(self.server.calls), 2)
        self.assertIn("left - right", (self.root / "calc.py").read_text())

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_project_creation_checks_and_no_clobber(self):
        self.env["HOME"] = str(self.root.parent)
        for name, text in {
            "app.py": "from calc import add\n",
            "calc.py": "from helper import unit\ndef add(left,right): return left - right\n",
            "helper.py": "unit=1\n",
            "checks.py": "from app import add\nfrom scale import factor\nassert add(2,3)*factor==10\n",
            "guard.py": "from app import add\nassert add(51,49)==100\n",
            "README.md": "Project\n",
        }.items():
            (self.root / name).write_text(text)
        created = self.root / "scale.py"
        self.server.edits = [
            [
                dict(file=2, before="left - right", after="left + right"),
                dict(file=3, before="Project", after="Addition"),
                dict(file=4, before="", after="factor=2\n"),
            ]
        ]
        flags = [
            "--project",
            "--test",
            "checks.py",
            "--with",
            "helper.py",
            "--guard",
            "guard.py",
            "--add",
            "README.md",
            "--create",
            created.name,
        ]
        patch = self.run_cli("--session", "feature", *flags, "fix and document")
        self.assertIn("--- /dev/null", patch)
        self.assertFalse(created.exists())
        self.assertNotIn("guard.py", str(self.server.calls))
        self.assertEqual(self.run_cli("--resume", "feature", "--diff"), patch)
        master, proc, prompt = self.interactive("--resume", "feature")
        prompt()
        created.write_text("user content\n")
        self.assertIn("already exists", prompt("/apply"))
        self.assertEqual(created.read_text(), "user content\n")
        self.assertEqual((self.root / "README.md").read_text(), "Project\n")
        created.unlink()
        self.assertIn("Applied", prompt("/apply"))
        self.assertEqual(created.read_text(), "factor=2\n")
        self.assertIn("passed", prompt("/check").lower())
        self.assertEqual(len(self.server.calls), 1)
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_scoped_cargo_project_and_unrunnable_manifests(self):
        (self.root / "src").mkdir()
        (self.root / "tests").mkdir()
        manifest = self.root / "Cargo.toml"
        manifest.write_text(
            '[package]\nname="fixture"\nversion="0.1.0"\nedition="2021"\n'
        )
        source = self.root / "src/lib.rs"
        wrong = "pub fn add(left:i32,right:i32)->i32 { left - right }\n"
        source.write_text(wrong)
        tests = self.root / "tests/public.rs"
        tests.write_text("#[test] fn adds(){assert_eq!(fixture::add(2,3),5);}\n")
        flags = ["--test", "Cargo.toml", "--project", "--with", "tests/public.rs"]
        self.assertIn("+++ b/src/lib.rs", self.run_cli(*flags, "repair add"))
        self.assertEqual(source.read_text(), wrong)
        source.write_text(wrong.replace(" - ", " + "))
        self.assertIn("Cargo tests 1", self.run_cli(*flags, "--check"))
        tests.write_text("")
        self.run_cli(*flags, "@auto stop", success=False)
        source.write_text("mod absent;")
        self.run_cli(
            "--test",
            "Cargo.toml",
            "--file",
            "src/lib.rs",
            "--solve",
            "@auto stop",
            success=False,
        )
        source.write_text(wrong)
        (self.root / "build.rs").write_text('fn main() { panic!("must never run"); }')
        self.run_cli(*flags, "--with", "build.rs", "@auto stop", success=False)
        manifest.write_text(
            manifest.read_text() + '[dependencies]\nmissing_fixture_dependency="1"\n'
        )
        self.run_cli(*flags, "@auto stop", success=False)
        self.assertEqual(len(self.server.calls), 1)
        self.assertFalse((self.root / "Cargo.lock").exists())
        self.assertFalse((self.root / "target").exists())

    @unittest.skipUnless(
        sys.platform == "darwin" and shutil.which("pytest"), "macOS and pytest"
    )
    def test_explicit_pytest_parametrization_and_setup_errors(self):
        self.env["PATH"] = (
            str(Path(shutil.which("pytest")).parent) + os.pathsep + self.env["PATH"]
        )
        source = self.root / "calc.py"
        source.write_text("def add(left,right):return left - right\n")
        tests = self.root / "test_calc.py"
        tests.write_text(
            'import pytest\nfrom calc import add\n@pytest.mark.parametrize("n",[2,5])\ndef test_add(n): assert add(2,n)==2+n\n'
        )
        flags = ["--pytest", tests.name, "--project"]
        self.assertIn("+++ b/calc.py", self.run_cli(*flags, "fix calc"))
        source.write_text("def add(left,right):return left + right\n")
        self.assertIn("pytest cases 2", self.run_cli(*flags, "--check"))
        for code in [
            "",
            "import pytest\n@pytest.mark.skip\ndef test_skip(): pass",
            "def test_x(): import missing_fixture_dependency",
            "def test_x(unknown_fixture): pass",
        ]:
            tests.write_text("import calc\n" + code)
            self.run_cli(*flags, "@auto stop", success=False)
        self.assertEqual(len(self.server.calls), 1)

    def test_native_diagnostic_is_bounded_and_actionable(self):
        adapter = self.root.parent / "codex"
        self.env["PATH"] = str(self.root.parent)
        adapter.write_text(
            f"#!{sys.executable}\n"
            "import sys\n"
            "sys.stderr.write('x'*120000+'PRIVATE TEXT The requested model is not supported when using Codex with this account.\\n')\n"
            "sys.exit(17)\n"
        )
        adapter.chmod(0o700)
        failed = subprocess.run(
            [CLI, "--model", "codex:fixture-unavailable", "short task"],
            env=self.env,
            cwd=self.root,
            text=True,
            capture_output=True,
            timeout=4,
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("Model unavailable for this account", failed.stderr)
        self.assertIn("codex:fixture-unavailable", failed.stderr)
        self.assertIn("--model", failed.stderr)
        self.assertNotIn("PRIVATE TEXT", failed.stderr)
        self.assertLess(len(failed.stderr), 600)
        self.assertFalse(self.server.calls)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_unrunnable_dependencies_do_not_dispatch(self):
        flags = [
            "--file",
            "calc.py",
            "--test",
            "checks.py",
            "--with",
            "helper.py",
            "--solve",
            "@auto repair",
        ]
        cases = [
            ("import missing_fixture_dependency", "pass", "import calc\nassert True"),
            ("pass", "import missing_fixture_dependency", "import helper\nassert True"),
            (
                "pass",
                "pass",
                "import unittest\nclass Case(unittest.TestCase):\n def test_one(self): import missing_fixture_dependency",
            ),
            ("pass", "pass", "if False: assert True"),
        ]
        for code, helper, checks in cases:
            (self.root / "calc.py").write_text(code)
            (self.root / "helper.py").write_text(helper)
            (self.root / "checks.py").write_text(checks)
            self.run_cli(*flags, success=False)
        self.assertFalse(self.server.calls)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_inherited_unittest_mixed_with_passing_assertion(self):
        source = self.root / "labels.py"
        entry = self.root / "checks.py"
        (self.root / "support.py").write_text(
            "import unittest\nclass Base(unittest.TestCase):pass\n"
        )
        smoke = "from labels import label\nassert isinstance(label(1),str)\n"
        mixed = (
            smoke
            + "from support import Base\nclass Labels(Base):\n def test_width(self):self.assertEqual(label(7),'0007')\n"
        )
        (self.root / "blind.py").write_text(mixed + "# hidden-marker\n")
        flags = ["--file", "labels.py", "--test", "checks.py", "--with", "support.py"]
        for guard in [[], ["--guard", "blind.py"]]:
            entry.write_text(smoke if guard else mixed)
            source.write_text("def label(n):return str(n)\n")
            self.run_cli(*flags, *guard, "--check", success=False)
            source.write_text("def label(n):return str(n).zfill(4)\n")
            self.run_cli(*flags, *guard, "--check")
            source.write_text("def label(n):return n\n")
            self.server.candidates = {
                "personal": (0, dict(before="return n", after="return str(n)"))
            }
            self.assertEqual(
                self.run_cli(*flags, *guard, "--solve", "pad labels", success=False), ""
            )
        self.assertNotIn("hidden-marker", str(self.server.calls))
        self.assertNotIn("blind.py", str(self.server.calls))
        entry.write_text(
            mixed + "def load_tests(loader,tests,pattern):return loader.suiteClass()\n"
        )
        source.write_text("def label(n):return str(n)\n")
        self.run_cli(*flags, "--check", success=False)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_candidate_evidence_guards_and_ambiguous_choices(self):
        del self.env["TOTEMCLI_PERMISSIONS"]
        self.server.candidates = {
            "early": (0, dict(before="x - y", after="y - x")),
            "later": (0.15, dict(before="x - y", after="abs(x - y)")),
        }
        Path(self.env["TOTEMCODE_AGENTS"]).write_text(
            json.dumps(
                [
                    dict(id=m, model=m, name=m, capabilities=["Python"])
                    for m in self.server.candidates
                ]
            )
        )
        calc = self.root / "calc.py"
        calc.write_text("def gap(x,y): return x - y\n")
        entry = self.root / "checks.py"
        entry.write_text("from calc import gap\nassert gap(6,9)==3\n")
        flags = ["--file", calc.name, "--test", entry.name]
        for mode in ("--team", "--race"):
            diff = self.run_cli(
                *flags, mode, "later,early", "--solve", "fix the gap", success=False
            )
            self.assertEqual("", diff)
        # Neither a literal nor a dynamic input establishes untested behavior.
        entry.write_text("from calc import gap\na = 6\nassert gap(a,9)==3\n")
        self.assertEqual(
            self.run_cli(
                *flags, "--team", "early,later", "--solve", "fix", success=False
            ),
            "",
        )
        master, proc, prompt = self.interactive(*flags, "--team", "early,later")
        prompt()
        self.assertIn("No winner", prompt("/solve fix"))
        self.assertIn("No pending edit", prompt("/apply"))
        self.assertIn("abs(x - y)", prompt("/pick later"))
        self.assertEqual(calc.read_text(), "def gap(x,y): return x - y\n")
        prompt("/discard")
        prompt("/permissions ask")
        guard = self.root / "holdout.py"
        guard.write_text("from calc import gap\nassert gap(4242,1)==4241\n")
        prompt("/guard holdout.py")
        for mode in ("/team", "/race"):
            prompt(mode + " early,later")
            self.assertIn("abs(x - y)", prompt("/solve choose"))
            self.assertNotIn("4242", str(self.server.calls))
            self.assertNotIn("holdout.py", str(self.server.calls))
            guard.write_text(guard.read_text() + "# external change\n")
            self.assertIn("holdout.py changed", prompt("/apply"))
            prompt("/discard")
        self.assertEqual(calc.read_text(), "def gap(x,y): return x - y\n")
        self.quit(master, proc)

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
    def test_incomplete_race_never_automatically_selects_a_winner(self):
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
            out = self.run_cli(*flags, "fix addition", success=False)
            self.assertEqual("", out)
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
    def test_function_retry_keeps_the_contract_and_discards_failed_bodies(self):
        original = "def add(left,right):\n    return left - right\n"
        source = self.root / "maths.py"
        source.write_text(original)
        (self.root / "checks.py").write_text("from maths import add\nassert add(2,3)==5\n")
        (self.root / "private.py").write_text("from maths import add\nassert add(31,13)==44\n")
        flags = ["--solve", "--file", source.name, "--test", "checks.py",
                 "--guard", "private.py", "--goal", "keep argument names"]
        self.server.answers = [
            "def add(left, right):\n    return left * right",
            "def add(left, right):\n    return left + right",
        ]
        output = self.run_cli(*flags, "fix addition")
        self.assertIn("+    return left + right", output)
        self.assertEqual(source.read_text(), original)
        first, second = [json.loads(body["messages"][-1]["content"]) for _, body in self.server.calls]
        self.assertEqual(first["file"]["text"], original)
        self.assertEqual(second["file"]["text"], "def add(left,right):\n    ...\n")
        self.assertEqual(first["checks"], second["checks"])
        self.assertEqual(first["task"], second["task"])
        self.assertIn("keep argument names", str(second))
        self.assertIn("AssertionError", second["retry"]["diagnostic"])
        self.assertNotIn("left * right", str(second))
        self.assertNotIn("left - right", str(second))
        self.assertNotIn("private.py", str(self.server.calls))
        self.assertNotIn("31,13", str(self.server.calls))

        self.server.calls.clear()
        self.server.answers = ["def add(left, right):\n    return 5"]
        self.run_cli(*flags, "fix addition", success=False)
        self.assertEqual(len(self.server.calls), 1)
        self.assertEqual(source.read_text(), original)
        self.assertNotIn("31,13", str(self.server.calls))

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_invalid_function_reply_recovers_with_exact_edit(self):
        original = "def add(left,right):\n    return left - right\n"
        (self.root / "maths.py").write_text(original)
        (self.root / "checks.py").write_text("from maths import add\nassert add(2,3)==5\n")
        self.server.answers = [
            "def add(left, right):\n    return left + right\nextra = 1",
            json.dumps({"before": "left - right", "after": "left + right"}),
        ]
        output = self.run_cli("--solve", "--file", "maths.py", "--test", "checks.py", "fix")
        self.assertNotIn("extra", output)
        self.assertIn("+    return left + right", output)
        system, user = self.server.calls[1][1]["messages"]
        self.assertIn("before and after", system["content"])
        self.assertEqual(json.loads(user["content"])["file"]["text"], original)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_equivalent_failed_edits_are_only_checked_once(self):
        source = self.root / "maths.py"
        original = "def add(left,right): return left - right\n"
        source.write_text(original)
        (self.root / "constants.py").write_text("ZERO = 0\n")
        (self.root / "checks.py").write_text(
            "from maths import add\nassert add(2,3)==5\n"
        )
        self.server.edits = [
            [{"file": 1, "before": "left - right", "after": "left * right"}],
            [{"file": 1, "before": "-", "after": "*"}],
        ]
        result = subprocess.run(
            [CLI, "--file", "maths.py", "--add", "constants.py", "--test",
             "checks.py", "--solve", "fix addition"],
            cwd=self.root, env=self.env, text=True, capture_output=True, timeout=10,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertEqual(result.stderr.count("checking proposed changes"), 1)
        self.assertIn("repeated the failing change", result.stderr)
        self.assertEqual(source.read_text(), original)
        self.assertEqual(len(self.server.calls), 2)
        retry = json.loads(self.server.calls[1][1]["messages"][-1]["content"])["retry"]
        self.assertIn("different edit", retry["instruction"])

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
        self.assertIn("Claude Code", prompt())
        self.assertIn("Claude Code", prompt("/status"))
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
            [row["harness"] for row in rows[:3]], ["routed", "totemcli", "codex"]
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
            ["totemcli", "specialist", "team", "race"],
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

    def interactive(self, *args, columns=0):
        master, slave = pty.openpty()
        if columns:
            termios.tcsetwinsize(slave, (41, columns))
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

        def prompt(command="", *, image=False, wait_for=""):
            if command:
                os.write(master, (command + "\r").encode())
            output = b""
            deadline = time.monotonic() + 4
            if image:
                suffix = b"\r\x1b[28C"
            elif "NO_COLOR" in self.env:
                suffix = "❯ ".encode() + b"\r\x1b[4C"
            else:
                # The cursor moves up from the transient guide to the draft.
                suffix = b"\r\x1b[4C"
            suffix += b"\x1b[?2026l"
            while (
                not (output.endswith(suffix) or output.endswith(
                    b"again within 2s to exit\x1b[1A\r\x1b[4C\x1b[?2026l"
                ) or (
                    output.endswith(b"\x1b8") and suffix + b"\x1b7" in output
                ))
                or wait_for.encode() not in output
                or (command and b"\x1b[?2004h" not in output)
            ):
                self.assertTrue(
                    select.select(
                        [master], [], [], max(0, deadline - time.monotonic())
                    )[0],
                    output,
                )
                chunk = os.read(master, 8192)
                self.assertTrue(chunk, f"Terminal closed before prompt: {output[-500:]!r}")
                output += chunk
            if "NO_COLOR" in self.env:
                self.assertNotRegex(output, rb"\x1b\[[0-9;]*m")
            return output.decode()

        return master, proc, prompt

    def quit(self, master, proc, command=b"/quit\r"):
        os.write(master, command)
        deadline = time.monotonic() + 3
        while proc.poll() is None and time.monotonic() < deadline:
            if select.select([master], [], [], 0.01)[0]:
                try:
                    if not os.read(master, 8192):
                        break
                except OSError:
                    break
        self.assertEqual(proc.wait(timeout=1), 0)

    def test_desktop_requests_bypass_chat_routing_and_history(self):
        self.env["HOME"] = str(self.root.parent)
        master, proc, prompt = self.interactive("--session", "desktop", "--agent", "auto")
        prompt()
        self.assertIn("What should I do", prompt("Use my computer and do it for me"))
        self.assertIn("cancelled", prompt(" "))
        self.assertIn("What should I do", prompt("use my computer"))
        os.write(master, b"\x03")
        self.assertIn("cancelled", prompt(wait_for="cancelled"))
        self.assertFalse(self.server.calls)
        record = (self.root.parent / ".totemcode" / "desktop.json").read_text().lower()
        self.assertNotIn("use my computer", record)
        self.assertIn("ok ✓", prompt("Explain the phrase use my computer"))
        self.assertEqual([p for p, body in self.server.calls], ["/v1/route","/v1/chat/completions"])
        self.quit(master, proc)

    def test_coding_turn_cannot_open_a_model_suggested_app_picker(self):
        envelope = '{"tool":"computer","app":""}'
        self.server.streams = {"personal": "data: " + json.dumps(
            {"choices": [{"delta": {"content": envelope}}]}
        ) + "\n\ndata: [DONE]\n\n"}
        master, proc, prompt = self.interactive("--file", "add.rs")
        prompt()
        for task in [
            "keep the signature. handle i32 endpoints. no code in chat",
            "inspect controls in src/main.rs",
            "inspect controls in TotemMissingWindowExample",
        ]:
            reply = prompt(task)
            self.assertNotIn("Which app?", reply)
            self.assertNotIn("read this window", reply)
            self.assertNotIn("computer tool", str(self.server.calls[-1]))
            self.assertIn(envelope, reply)
        self.quit(master, proc)

    def test_streamed_tool_reply_requires_a_complete_interactive_request(self):
        envelope = '{"tool":"computer","app":"Finder"}'
        def events(data):
            return "".join(
                "data: " + json.dumps({"choices":[{"delta":{"content":part}}]}) + "\n\n"
                for part in [data[:2],data[2:11],data[11:]]
            ) + "data: [DONE]\n\n"

        self.server.streams = {"personal": events(envelope)}
        self.assertEqual(self.run_cli("script").strip(), envelope)
        self.assertNotIn("computer tool", str(self.server.calls[-1]))
        self.env["HOME"] = str(self.root.parent)
        master, proc, prompt = self.interactive("--session","streamtool")
        prompt()
        response=prompt("Can you retrieve the budget spreadsheet?")
        if sys.platform=="darwin":
            self.assertIn("computer tool",str(self.server.calls[-1]))
            self.assertNotIn(envelope, response)
            if "window server is unavailable" not in response:
                self.assertIn("Let personal use Finder", response)
                self.assertIn("No window was shared",prompt("n"))
            self.assertNotIn("budget spreadsheet",(self.root.parent / ".totemcode/streamtool.json").read_text())
        else:
            self.assertIn(envelope, response)
        self.assertEqual(len(self.server.calls),2)
        self.server.streams["personal"] = events(envelope + " is an example.")
        self.assertIn(envelope+" is an example.",prompt("show an example"))
        self.assertEqual(len(self.server.calls),3)
        self.quit(master,proc)

    def test_images_are_single_turn_and_excluded_from_router_backup_and_session(self):
        self.env["HOME"] = str(self.root.parent)
        sample = SCREENSHOT
        (self.root / "sample image.png").write_bytes(base64.b64decode(sample))
        master, proc, prompt = self.interactive(
            "--session", "images", "--backup", "spare"
        )
        prompt()
        self.assertIn("PNG or JPEG", prompt("/image add.rs"))
        self.assertIn(
            "[Image 1 · PNG · 1 KiB]", prompt("/image sample image.png", image=True)
        )
        self.assertFalse(self.server.calls)
        prompt("@auto inspect")
        router, worker = self.server.calls
        self.assertNotIn(sample, str(router))
        parts = worker[1]["messages"][-1]["content"]
        self.assertEqual(
            parts[1]["image_url"]["url"], "data:image/png;base64," + sample
        )
        self.assertEqual(json.loads(parts[0]["text"])["task"], "inspect")
        prompt("/image sample image.png", image=True)
        prompt("plain chat")
        self.assertIn(sample, str(self.server.calls[-1]))
        self.assertNotIn(
            sample, (self.root.parent / ".totemcode/images.json").read_text()
        )
        prompt("/image sample image.png", image=True)
        os.write(master, b"\x1b\x1b")
        prompt()
        prompt("next")
        self.assertNotIn(sample, str(self.server.calls[-1]))
        self.server.limits = {"personal": (429, "rate_limit_exceeded")}
        prompt("/image sample image.png", image=True)
        prompt("do not transfer")
        self.assertEqual(len(self.server.calls), 5)
        self.quit(master, proc)

    def test_screenshot_drop_stays_in_the_draft_until_a_message_is_sent(self):
        sample = SCREENSHOT
        image = self.root / "Screenshot 2026-12-13 at 9.02.34 PM.png"
        image.write_bytes(base64.b64decode(sample))
        master, proc, prompt = self.interactive(columns=99)
        prompt()
        path = str(image).replace(" ", "\\ ")
        pasted = "\x1b[200~" + path + " \x1b[201~"
        self.assertIn("[Image 1 · PNG", prompt(pasted, image=True))
        os.write(master, b"\r")
        self.assertIn("[Image 1 · PNG", prompt(image=True))
        self.assertFalse(self.server.calls)
        prompt("describe it")
        self.assertEqual(len(self.server.calls), 1)
        parts = self.server.calls[0][1]["messages"][-1]["content"]
        self.assertEqual(json.loads(parts[0]["text"])["task"], "describe it")
        self.assertEqual(parts[1]["image_url"]["url"], "data:image/png;base64," + sample)
        self.assertNotIn(image.name, str(self.server.calls))
        prompt(image.as_uri(), image=True)
        prompt("\x7fjust text")
        self.assertEqual(len(self.server.calls), 2)
        self.assertNotIn(sample, str(self.server.calls[-1]))
        self.assertNotIn("[Image", str(self.server.calls[-1]))
        self.quit(master, proc)

    def test_styled_screenshot_replaces_the_path_before_the_next_prompt(self):
        self.env.pop("NO_COLOR")
        path = self.root / "A screen capture.png"
        path.write_bytes(base64.b64decode(SCREENSHOT))
        master, proc, prompt = self.interactive(columns=80)
        prompt()
        output = prompt(f"\x1b[200~'{path}'\x1b[201~", image=True)
        before, cleared, after = output.partition("\x1b[J")
        self.assertTrue(cleared)
        self.assertIn(path.name, before)
        self.assertNotIn(path.name, after)
        self.assertIn("\x1b[7m Image 1 · PNG · 1 KiB \x1b[0m", after)
        self.assertFalse(self.server.calls)
        self.quit(master, proc, b"\x03\x03")

    def test_native_image_formats_and_private_temporary_files(self):
        sample = SCREENSHOT
        (self.root / "image.png").write_bytes(base64.b64decode(sample))
        self.env["PATH"] = str(self.root.parent)
        self.env.pop("TOTEMCODE_AGENTS")
        for program, model in [("codex", "codex"), ("claude", "cli:claude")]:
            adapter = self.root.parent / program
            adapter.write_text(
                f"#!{sys.executable}\n"
                + r"""
from pathlib import Path
import sys,json
if "--image" in sys.argv:
    image=Path(sys.argv[sys.argv.index("--image")+1])
    assert image.read_bytes().startswith(b"\x89PNG")
    assert image.parent.stat().st_mode & 0o077 == 0
    Path(sys.argv[0]).with_suffix(".path").write_text(str(image))
    assert "inspect" in sys.stdin.read()
    print("seen sample")
else:
    assert "--input-format" in sys.argv
    blocks=json.loads(sys.stdin.readline())["message"]["content"]
    assert blocks[1]["source"]["data"].startswith("iVBORw")
    print(json.dumps(dict(type="result",is_error=False,result="seen sample")))
"""
            )
            adapter.chmod(0o700)
            master, proc, prompt = self.interactive("--model", model)
            prompt()
            prompt("/image image.png", image=True)
            self.assertIn("seen sample", prompt("inspect"))
            self.quit(master, proc)
        self.assertFalse(Path((self.root.parent / "codex.path").read_text()).exists())
        self.assertFalse(self.server.calls)

    def test_desktop_rpc_is_read_only_and_scoped_by_default(self):
        self.run_cli("--computer", "mcp", success=False)
        calls = [
            ("initialize", dict(protocolVersion="2025-11-25")),
            ("tools/list", {}),
            (
                "tools/call",
                dict(name="click", arguments={"element_index": 1, "snapshot": 1}),
            ),
            ("tools/call", dict(name="screenshot", arguments={})),
            ("tools/call", dict(name="get_app_state", arguments={"app": "other-app"})),
            ("tools/call", dict(name="shell", arguments={})),
        ]
        lines = "".join(
            json.dumps(dict(jsonrpc="2.0", id=n, method=name, params=p)) + "\n"
            for n, (name, p) in enumerate(calls)
        )
        result = subprocess.run(
            [CLI, "--computer", "mcp", "--app", "synthetic-app"],
            input=lines,
            cwd=self.root,
            env=self.env,
            timeout=4,
            check=True,
            capture_output=True,
            text=True,
        )
        replies = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertEqual([r["id"] for r in replies], list(range(len(calls))))
        self.assertEqual(
            {t["name"] for t in replies[1]["result"]["tools"]},
            {"list_apps", "get_app_state"},
        )
        self.assertTrue(all(r["result"]["isError"] for r in replies[2:]))
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("/computer use", prompt("/computer"))
        self.assertIn("No pending", prompt("/computer run"))
        self.assertIn("use APP", prompt("/computer ask inspect"))
        self.quit(master, proc)
        self.assertFalse(self.server.calls)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Wayland fixture")
    def test_image_paste_shortcut_in_a_draft(self):
        self.env.update(WAYLAND_DISPLAY="fixture", PATH=str(self.root.parent))
        stub = self.root.parent / "wl-paste"
        stub.write_text(
            f"#!/bin/sh\n/usr/bin/base64 -d <<'DATA'\n{SCREENSHOT}\nDATA\n"
        )
        stub.chmod(0o700)
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("[Image 1", prompt("describe \x16please"))
        parts = self.server.calls[-1][1]["messages"][-1]["content"]
        self.assertEqual(parts[1]["type"], "image_url")
        self.quit(master, proc)

    @unittest.skipUnless(sys.platform == "darwin", "macOS verifier")
    def test_code_output_shows_visible_checks_only(self):
        del self.env["NO_COLOR"]
        (self.root / "maths.py").write_text("def add(left,right):return left - right\n")
        (self.root / "visible.py").write_text(
            "from maths import add\nprint('total',add(2,3))\nassert add(2,3)==5\n"
        )
        (self.root / "guard.py").write_text(
            "from maths import add\nprint('never display me')\nassert add(7,3)==10\n"
        )
        master, proc, prompt = self.interactive(
            "--file", "maths.py", "--test", "visible.py", "--guard", "guard.py"
        )
        prompt()
        output = prompt("/solve fix addition")
        self.assertIn("\x1b[38;5;210mFAIL  visible.py", output)
        self.assertIn("\x1b[38;5;114mPASS  visible.py", output)
        self.assertIn("│ total 5", output)
        self.assertIn('File "visible.py"', output)
        self.assertNotIn('File "<string>"', output)
        self.assertNotIn("/.tmp", output)
        self.assertNotIn("never display me", output)
        self.assertNotIn("never display me", str(self.server.calls))
        self.quit(master, proc)

    def test_colored_code_review_and_plain_patches(self):
        del self.env["NO_COLOR"]
        master, proc, prompt = self.interactive("--file", "add.rs", columns=106)
        # Monochrome chrome uses emphasis only. Color is reserved for code.
        self.assertNotRegex(prompt(), r"\x1b\[(?:[34][0-9]|9[0-9])m")
        review = prompt("/edit repair")
        self.assertIn("\x1b[38;5;114madd.rs\x1b[0m", review)
        self.assertIn("\x1b[38;5;114m+1\x1b[0m", review)
        self.assertIn("\x1b[38;5;210m-1\x1b[0m", review)
        self.assertIn("\x1b[38;5;81mfn\x1b[0m", review)
        for paint, sign in [(52, "-"), (22, "+")]:
            line = next(s for s in review.splitlines() if f"\x1b[48;5;{paint}m" in s)
            self.assertTrue(line.startswith(f"  \x1b[48;5;{paint}m"))
            self.assertTrue(line.endswith("\x1b[0m"))
            text = re.sub(r"\x1b\[[0-9;]+m", "", line)
            self.assertEqual(len(text), 104)
            self.assertIn(f"1 {sign} fn add", text)
            self.assertIn(f"left {sign} right", text)
        termios.tcsetwinsize(master, (24, 32))
        small = prompt("/diff")
        for paint in [52, 22]:
            lines = [s for s in small.splitlines() if f"\x1b[48;5;{paint}m" in s]
            self.assertGreater(len(lines), 1)
            for line in lines:
                self.assertEqual(len(re.sub(r"\x1b\[[0-9;]+m", "", line)), 30)
                self.assertTrue(line.endswith("\x1b[0m"))
        self.assertEqual(self.file.read_text(), self.original)
        self.assertIn("Applied  \x1b[38;5;114madd.rs", prompt("/apply"))
        self.server.candidates = {
            "personal": (
                0,
                dict(before=self.original.splitlines(keepends=True)[1], after=""),
            )
        }
        self.assertIn("\x1b[38;5;210madd.rs", prompt("/edit remove last line"))
        self.quit(master, proc)
        raw = self.run_cli("--file", "add.rs", "--edit", "remove last line")
        self.assertIn("+++ b/add.rs", raw)
        self.assertNotIn("\x1b", raw)
        subprocess.run(
            ["git", "apply", "--check", "-"],
            cwd=self.root,
            input=raw,
            text=True,
            check=True,
        )

    def test_unicode_diff_and_plain_fallback(self):
        before = 'const item = "🦀";\r\n'
        after = 'const item = "👩🏽‍💻";\r\n\r\n'
        path = self.root / "label.ts"
        path.write_bytes(before.encode())
        self.server.candidates = {"personal": (0, dict(before=before, after=after))}
        m, p, ask = self.interactive("--file", path.name, columns=48)
        ask()
        self.assertIn("+++ b/label.ts", ask("/edit change item"))
        self.quit(m, p)

        self.env.pop("NO_COLOR")
        m, p, ask = self.interactive("--file", path.name, columns=48)
        ask()
        review = ask("/edit change item")
        for text in ("🦀", "👩🏽‍💻"):
            row = next(line for line in review.splitlines() if text in line)
            self.assertIn(" " * 44 + "\x1b[44D", row)
            self.assertTrue(row.endswith("\x1b[0m"))
        self.assertEqual(review.count("\x1b[48;5;22m"), 2)
        self.assertEqual(path.read_bytes(), before.encode())
        self.assertIn("Applied", ask("yes"))
        self.assertEqual(path.read_bytes(), after.encode())
        self.quit(m, p)

    def test_live_box_shows_green_code_and_keeps_the_next_message_local(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        self.server.first_token = threading.Event()
        self.addCleanup(self.server.first_token.set)
        self.server.code = [
            "Run `play.py`\n`", "``py", "thon\n",
            "".join(f"print({i})\n" for i in range(60)), "```\n",
            "```diff\n-old\n+new\n```\n",
        ]
        m, proc, prompt = self.interactive(columns=92)
        prompt()
        waiting = self.wizard(m, b"paced code\r", "Draft a follow-up")
        self.assertIn(b"\x1b[38;1H", waiting)
        self.assertTrue(self.server.waiting.wait(2))
        self.wizard(m, b"discard me", "discard me")
        self.wizard(m, b"\x1b\x1b", "Draft a follow-up")
        self.wizard(m, "use 界".encode(), "use 界")
        self.server.first_token.set()
        reply = self.wizard(m, b"", "+new")
        self.assertIn("\x1b[38;5;78m●".encode(), reply)
        self.assertIn(b"\x1b[38;5;114mplay.py", reply)
        self.assertIn(b"\x1b[38;5;114mprint(59)", reply)
        self.assertRegex(reply, rb"\x1b\[48;5;52m[^\r\n]*-old")
        self.assertRegex(reply, rb"\x1b\[48;5;22m[^\r\n]*\+new")
        self.assertNotIn(b"```", reply)
        tail = reply.split(b"+new", 1)[1]
        if "use 界".encode() not in tail:
            tail += self.wizard(m, b"", "use 界")
        self.assertIn(b"\x1b[38;1H", tail)
        termios.tcsetwinsize(m, (22, 71))
        proc.send_signal(signal.SIGWINCH)
        self.wizard(m, b"", "\x1b[19;1H")
        self.wizard(m, b"!!\x7f", "use 界!")
        self.server.release.set()
        self.wizard(m, b"", "Enter send")
        self.assertEqual(len(self.server.calls), 1)
        self.assertIn("ok ✓", prompt(" please"))
        messages = self.server.calls[-1][1]["messages"]
        self.assertEqual(messages[-2]["content"], "".join(self.server.code))
        self.assertEqual(json.loads(messages[-1]["content"])["task"], "use 界! please")
        self.assertEqual(len(self.server.calls), 2)
        self.quit(m, proc, b"\x03\x03")

    def test_live_typing_paste_spans_worker_completion_without_submitting(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        self.server.first_token = threading.Event()
        self.server.first_token.set()
        self.server.code = ["sample"]
        m, proc, prompt = self.interactive(columns=80)
        prompt()
        self.wizard(m, b"paced code\r", "sample")
        self.wizard(m, b"\x1b[200~a note", "Pasting")
        self.server.release.set()
        self.wizard(m, b"\nsecond line\x1b[201~", "Enter send")
        self.assertEqual(len(self.server.calls), 1)
        os.write(m, b"\r")
        self.assertIn("ok ✓", prompt(wait_for="ok ✓"))
        messages = self.server.calls[-1][1]["messages"]
        self.assertEqual(json.loads(messages[-1]["content"])["task"], "a note\nsecond line")
        self.quit(m, proc)

    def test_green_code_is_terminal_only(self):
        text = "Run `play.py`\n```py\nprint('hello')\n```"
        event = json.dumps({"choices": [{"delta": {"content": text}}]})
        self.server.streams = {"personal": f"data: {event}\n\ndata: [DONE]\n\n"}
        m, proc, prompt = self.interactive(columns=92)
        prompt()
        self.assertIn(text, prompt("show code").replace("\r", ""))
        self.quit(m, proc)
        self.env.pop("NO_COLOR")
        self.assertEqual(self.run_cli("show code").strip(), text)

    def test_conversation_dock_and_follow_up_after_two_turns(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        master, proc, prompt = self.interactive(columns=200)
        self.assertIn("What should we build?", prompt())
        for message in ("hey", "what next?"):
            transcript, end, editor = prompt(message).rpartition("\x1b[?2004h")
            self.assertTrue(end)
            self.assertIn(f"❯ {message}", transcript)
            self.assertNotIn("────", transcript)
            self.assertNotIn("· working", transcript)
            self.assertNotIn("elapsed", transcript)
            self.assertEqual(transcript.count("●\x1b[0m \x1b[1mpersonal\x1b[0m"), 1)
            self.assertIn("\n  \x1b[2m│\x1b[0m ok ✓", transcript)
            self.assertIn("\x1b[38;1H", editor)
            self.assertIn("Ask a follow-up…", editor)
            if message == "hey":
                palette = self.wizard(master, b"/", "Tab complete")
                self.assertIn(b"/summon", palette)
                self.assertIn(b"\x1b[38;1H", palette)
                os.write(master, b"\x1b\x1b")
                self.assertIn("Ask a follow-up…", prompt())
            else:
                self.assertIn("\x1b8\x1b[J", transcript)
        self.assertEqual(len(self.server.calls), 2)
        self.assertIn("hey", str(self.server.calls[1][1]["messages"]))
        self.quit(master, proc, b"\x03\x03")

    def test_provider_questions_never_add_a_recipient_or_change_the_next_turn(self):
        bins = self.mock_native_pair()
        m, p, ask = self.interactive("--file", self.file.name, columns=106)
        ask()
        log = bins / "requests"

        def sent(prompt, *workers):
            log.write_text("")
            answer = ask(prompt)
            calls = [json.loads(s) for s in log.read_text().splitlines()]
            self.assertCountEqual([worker for worker, _ in calls], workers, prompt)
            for _, messages in calls:
                payload = json.loads(messages[-1]["content"])
                self.assertEqual(payload["file"]["content"], self.original)
            return answer

        for question in (
            "Can I use Claude to review code without signing in?",
            "Could I ask @claude to explain files offline?",
            "Can I use Claude?",
            "Have Claude and Codex been used in this chat?",
            "Have both Codex and Claude reviewed this?",
            "Have Claude and Codex ever agreed",
        ):
            sent(question, "codex")
            sent("next question", "codex")
        for typo in ("talk to claud", "switch to clade"):
            self.assertIn("nothing sent", sent(typo))
        sent("ask both Claude and Codex to review this file", "claude", "codex")
        sent("next question", "codex")
        sent("can we switch to claude?")
        sent("Can I use Codex to check my code?", "claude")
        sent("have Codex look at this", "codex")
        sent("next question", "claude")
        self.quit(m, p)
        self.assertFalse(self.server.calls)

    def test_streaming_keeps_an_unchanged_draft_between_words(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        self.server.first_token = threading.Event()
        self.server.first_token.set()
        step = threading.Event()
        self.addCleanup(step.set)

        def tokens():
            yield "first "
            for token in ("second ", "third ", "fourth ", "fifth ", "sixth "):
                if not step.wait(4):
                    return
                step.clear()
                yield token
        self.server.code = tokens()
        m, p, ask = self.interactive(columns=92)
        ask()
        # Match an actual response token, never the "Ask first" footer.
        self.wizard(m, b"paced code\r", "\x1b[0m first ")
        # Wait for the keypress frame to finish. The cursor must stay at
        # the end of this unsent draft between separately delivered words.
        caret = "\x1b[39;15H\x1b[?2026l"
        self.assertIn(b"next draft", self.wizard(m, b"next draft", caret))
        for token in ("second ", "third ", "fourth ", "fifth ", "sixth "):
            step.set()
            frame = self.wizard(m, b"", caret)
            self.assertEqual(frame.count(token.encode()), 1)
            self.assertNotIn(b"next draft", frame)
            self.assertNotIn(b"\x1b[J", frame)
        self.server.release.set()
        self.wizard(m, b"", "Enter send")
        self.assertEqual(len(self.server.calls), 1)
        self.assertIn("ok ✓", ask(" please"))
        messages = self.server.calls[-1][1]["messages"]
        self.assertEqual(messages[-2]["content"], "first second third fourth fifth sixth ")
        self.assertEqual(json.loads(messages[-1]["content"])["task"], "next draft please")
        self.quit(m, p)

    def test_natural_switch_is_local_sticky_and_resumable(self):
        bins = self.mock_native_pair()
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        m, p, ask = self.interactive("--session", "switch", columns=92)
        ask()
        self.assertIn("codex answered", ask("hi"))
        switched = ask("i wanna talk to claude")
        self.assertIn("Switched to Claude Code", switched)
        self.assertIn("Claude Code", switched.rpartition("\x1b[?2004h")[2])
        self.assertNotIn("answered", switched)
        self.assertNotIn("working", switched)
        self.assertIn("claude answered", ask("pick a rover name"))
        self.assertIn("Already using Claude Code", ask("can I talk to Claude Code?"))
        self.assertIn("codex answered", ask("ask codex to suggest a second option"))
        self.assertIn("claude answered", ask("what was your pick?"))
        self.quit(m, p)
        m, p, ask = self.interactive("--resume", "switch", columns=92)
        self.assertIn("Claude Code", ask())
        self.assertIn("claude answered", ask("continue"))
        self.assertIn("Switched to Codex CLI", ask("switch back to codex"))
        self.assertIn("codex answered", ask("what was the last reply?"))
        self.quit(m, p)
        m, p, ask = self.interactive(columns=92)
        self.assertIn("Codex CLI", ask())
        self.quit(m, p)
        calls = [json.loads(s) for s in (bins / "requests").read_text().splitlines()]
        self.assertEqual([c[0] for c in calls],
                         ["codex", "claude", "codex", "claude", "claude", "codex"])
        self.assertNotIn("i wanna talk to", str(calls))
        self.assertIn("codex answered", str(calls[1]))
        self.assertEqual(len(calls[2][1]), 2)
        self.assertEqual(json.loads(calls[2][1][-1]["content"])["task"], "suggest a second option")
        self.assertNotIn("rover name", str(calls[2]))
        self.assertIn("pick a rover name", str(calls[3]))
        self.assertNotIn("second option", str(calls[3]))
        self.assertEqual(len(calls[-1][1]), 4)
        self.assertIn("continue", str(calls[-1]))
        self.assertNotIn("rover name", str(calls[-1]))
        self.assertFalse(self.server.calls)

    def test_natural_switch_missing_cli_and_pasted_instructions(self):
        bins = self.mock_native_pair()
        (bins / "claude").unlink()
        m, p, ask = self.interactive(columns=92)
        ask()
        for text in ("i wanna talk to claude", "ask @absent to check this", "ask Claude: hey"):
            self.assertIn("Nothing sent", ask(text))
        self.assertFalse((bins / "requests").exists())
        for text in (b"switch to @review", b"ask codex to explain this"):
            self.wizard(m, b"\x1b[200~" + text + b"\x1b[201~\r", "Pasted agent request")
            self.wizard(m, b"\x1b\x1b", "\x1b[4C\x1b[?2026l")
        self.assertFalse((bins / "requests").exists())
        self.assertIn("codex answered", ask("continue"))
        self.quit(m, p)
        self.assertFalse(self.server.calls)

    def test_natural_route_preview_is_local_and_cancelable(self):
        bins = self.mock_native_pair()
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        m, p, ask = self.interactive(columns=106)
        ask()
        self.wizard(m, b"i wanna talk to claude", "Switch to @claude")
        self.wizard(m, b"\x1b\x1b", "What should we build?")
        self.wizard(m, b"ask both Claude and Codex to review", "Ask @claude + @codex")
        self.wizard(m, b"\x1b\x1b", "What should we build?")
        self.wizard(m, b"ask Claude to review", "Ask @claude once")
        self.wizard(m, b"\x1b\x1b", "What should we build?")
        self.assertFalse((bins / "requests").exists())
        self.assertIn("codex answered", ask("hello"))
        self.quit(m, p)

    def test_named_question_stays_pinned_but_chat_switch_keeps_backup(self):
        bins = self.mock_native_pair()
        (bins / "claude.mode").write_text("quota")
        m, p, ask = self.interactive()
        ask()
        self.assertIn("No switch made", ask("ask Claude to explain limits"))
        self.assertIn("Switched to Claude Code", ask("let me talk to claude"))
        self.assertIn("codex answered", ask("continue"))
        self.assertIn("codex answered", ask("still here"))
        self.quit(m, p)
        self.assertEqual([json.loads(s)[0] for s in (bins / "requests").read_text().splitlines()],
                         ["claude", "claude", "codex", "codex"])

    def test_named_chat_bypasses_auto_and_never_dispatches_nested_commands(self):
        bins = self.mock_native_pair()
        m, p, ask = self.interactive("--agent", "auto")
        ask()
        self.assertIn("claude answered", ask("switch to Claude and explain the cache"))
        self.assertIn("codex answered", ask("ask codex to ask claude and codex to build a parser"))
        self.assertIn("claude answered", ask("continue"))
        self.assertIn("codex answered", ask("ask codex: /clear"))
        self.assertIn("Switched to Codex CLI", ask("@codex"))
        self.assertIn("codex answered", ask("hey"))
        self.quit(m, p)
        calls = [json.loads(s) for s in (bins / "requests").read_text().splitlines()]
        self.assertEqual([x[0] for x in calls], ["claude", "codex", "claude", "codex", "codex"])
        self.assertEqual([json.loads(x[1][-1]["content"])["task"] for x in calls], [
            "explain the cache", "ask claude and codex to build a parser", "continue", "/clear", "hey"
        ])
        self.assertFalse(self.server.calls)

    def test_natural_switch_respects_roster_and_script_boundary(self):
        m, p, ask = self.interactive()
        ask()
        self.assertIn("Nothing sent", ask("switch to claude"))
        self.assertIn("Switched to @rust", ask("chat with @rust"))
        self.assertFalse(self.server.calls)
        self.assertIn("ok ✓", ask("how do i talk to Claude?"))
        self.assertEqual(self.server.calls[-1][1]["model"], "coder")
        self.assertIn("Keep this local", str(self.server.calls[-1]))
        self.quit(m, p)
        self.run_cli("talk to @rust")
        self.assertEqual(self.server.calls[-1][1]["model"], "personal")
        self.assertIn("talk to @rust", str(self.server.calls[-1]))

    def test_natural_switch_honors_pool_alias_and_one_off_pin(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        self.assertIn("Switched to @builder", ask("I want to talk to @builder"))
        self.assertIn("reply from second", ask("build a filter"))
        self.assertIn("reply from first", ask("ask @fast to suggest a name"))
        self.assertIn("reply from second", ask("continue"))
        self.assertEqual((len(fast.calls), len(builder.calls)), (1, 2))
        self.assertNotIn("build a filter", str(fast.calls))
        self.assertNotIn("suggest a name", str(builder.calls))
        self.assertFalse(self.server.calls)
        self.quit(m, p)

    def test_conversation_labels_only_the_model_that_answered(self):
        bins = self.mock_native_pair()
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        master, proc, prompt = self.interactive(columns=96)
        prompt()
        self.assertIn("\x1b[1mCodex\x1b[0m\r\n  \x1b[2m│\x1b[0m codex answered", prompt("hello"))
        (bins / "codex.mode").write_text("quota")
        switched = prompt("continue")
        self.assertIn("usage limit", switched)
        self.assertNotIn("\x1b[1mCodex", switched)
        self.assertIn("\x1b[1mClaude\x1b[0m\r\n  \x1b[2m│\x1b[0m claude answered", switched)
        self.assertIn("Claude Code", switched.rpartition("\x1b[?2004h")[2])
        self.quit(master, proc)

    def test_cancel_clears_the_live_wait_before_an_answer(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        master, proc, prompt = self.interactive(columns=80)
        prompt()
        self.wizard(master, b"slow call\r", "Ctrl+C to stop")
        self.assertTrue(self.server.waiting.wait(2))
        proc.send_signal(signal.SIGINT)
        stopped = prompt()
        before, notice, after = stopped.partition("Interrupted locally")
        self.assertTrue(notice)
        self.assertIn("\r\x1b[2K", before)
        self.assertNotIn("\x1b[1mpersonal", stopped)
        self.assertIn("\x1b[38;1H", after)
        self.assertIn("ok ✓", prompt("new question"))
        self.quit(master, proc)

    def test_conversation_distinguishes_two_workers_on_the_same_model(self):
        bins = self.mock_native_pair()
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        exe = bins / "codex"
        exe.write_text(f"#!{sys.executable}\n" + """
import sys, time
from pathlib import Path
done = Path(__file__).with_suffix(".reviewed")
if "@reviewer" in sys.stdin.read():
    print("review result")
    done.touch()
else:
    for _ in range(100):
        if done.exists():
            break
        time.sleep(0.01)
    time.sleep(0.1)
    print("builder result")
""")
        master, proc, prompt = self.interactive(columns=98)
        prompt()
        result = prompt("summon two agents to review the cache").partition("\x1b[?2004l")[2]
        for role, answer in (("builder", "builder result"), ("reviewer", "review result")):
            self.assertIn(
                f"\x1b[1mCodex\x1b[0m  \x1b[2m@{role}\x1b[0m\r\n  \x1b[2m│\x1b[0m {answer}",
                result,
            )
        self.assertLess(result.index("review result"), result.index("builder result"))
        self.assertNotIn("Summoning", result)
        self.assertNotIn("0.0s", result)
        self.assertNotIn("Prioritize a concrete", result)
        self.assertNotIn("/jobs", result)
        self.assertIn("builder result", prompt("/jobs 1"))
        self.assertIn("review result", prompt("/jobs 2"))
        mixed = prompt("/summon @codex plan | @claude review")
        self.assertIn("\x1b[1mCodex\x1b[0m\r\n", mixed)
        self.assertIn("\x1b[1mClaude\x1b[0m\r\n", mixed)
        self.assertNotIn("\x1b[1;7m", mixed)
        self.quit(master, proc)

    def test_send_burst_clears_before_the_first_streamed_token(self):
        self.env.pop("NO_COLOR")
        self.server.first_token = threading.Event()
        self.addCleanup(self.server.first_token.set)
        master, proc, prompt = self.interactive(columns=100)
        prompt()
        os.write(master, b"hold stream\r")
        output = b""

        def until(marker):
            nonlocal output
            deadline = time.monotonic() + 3
            while marker not in output.partition(b"\x1b[?2004l")[2]:
                remaining = max(0, deadline - time.monotonic())
                self.assertTrue(select.select([master], [], [], remaining)[0], output[-120:])
                output += os.read(master, 8192)

        until(b"\x1b[0m\x1b8")
        self.assertTrue(self.server.waiting.wait(2))
        self.server.first_token.set()
        until(b"partial-text")
        self.assertIn(b"\x1b8\x1b[J", output.partition(b"\x1b[?2004l")[2])
        self.assertIn("personal\x1b[0m\r\n  \x1b[2m│\x1b[0m partial-text".encode(), output)
        until(b"partial-text\x1bD")
        remaining = output.split(b"partial-text", 1)[1]
        while b"\x1b[?2026l" not in remaining:
            self.assertTrue(select.select([master], [], [], 1)[0])
            remaining += os.read(master, 8192)
        self.assertIn(b"Draft a follow-up", remaining)
        self.assertNotIn(b"\x1b[0m\x1b8", remaining)
        proc.send_signal(signal.SIGINT)
        self.assertIn("Interrupted locally", prompt())
        self.assertEqual(len(self.server.calls), 1)
        self.assertNotIn("\x1b[0m\x1b8", prompt("next task").rpartition("\x1b[?2004h")[0])
        self.quit(master, proc)

    def test_send_burst_runs_once_while_the_worker_is_busy(self):
        self.env.pop("NO_COLOR")
        self.server.candidates = {"personal": (0.7, "worker reply")}
        master, proc, prompt = self.interactive(columns=100)
        prompt()
        # Inspect the foreground request, between the two editor sessions.
        result = prompt("a normal prompt").partition("\x1b[?2004l")[2].rpartition("\x1b[?2004h")[0]
        frames, clear, answer = result.partition("\x1b8\x1b[J")
        self.assertTrue(clear)
        self.assertGreater(frames.count("\x1b[0m\x1b8"), 2)
        self.assertEqual(result.count("\x1b7"), result.count("\x1b8"))
        self.assertIn("worker reply", answer)
        self.assertNotIn("\x1b[0m\x1b8", answer)
        self.assertIn("Draft a follow-up", frames)
        self.assertIn("Ctrl+C to stop", result)
        self.assertIn("\r\x1b[2K\r\n  \x1b[38;5;78m●\x1b[0m \x1b[1mpersonal", result)
        self.assertNotIn("elapsed", result)
        self.assertEqual(len(self.server.calls), 1)
        body = self.server.calls[0][1]["messages"][-1]["content"]
        self.assertEqual(json.loads(body)["task"], "a normal prompt")
        self.quit(master, proc)

    def test_welcome_spin_on_resize_preserves_draft_and_stops_after_submit(self):
        self.env.pop("NO_COLOR")
        self.env.pop("TOTEMCODE_ROUTER_URL")
        master, proc, prompt = self.interactive(columns=99)
        start = prompt()
        self.assertIn("Ctrl+V", start)
        if sys.platform == "darwin":
            self.assertIn("Ctrl+S screenshot", start)
        self.assertIn("\x1b[12;24H", start)
        self.assertIn("\x1b[38;1H", start)

        def read_until(marker, count=1):
            output = b""
            deadline = time.monotonic() + 4
            while output.count(marker) < count:
                remaining = max(0, deadline - time.monotonic())
                self.assertTrue(select.select([master], [], [], remaining)[0], output[-160:])
                output += os.read(master, 8192)
            return output

        def resize(width, height, *, background=False):
            termios.tcsetwinsize(master, (height, width))
            # Reproduce a resize that wakes the CLI's watcher instead of
            # interrupting the thread waiting for a keystroke. Other platforms
            # (including Linux without tgkill) still get the normal signal.
            if background and sys.platform.startswith("linux"):
                import ctypes
                notify = getattr(ctypes.CDLL(None), "tgkill", None)
                tasks = Path(f"/proc/{proc.pid}/task")
                if notify and tasks.is_dir():
                    for task in tasks.iterdir():
                        try:
                            name = (task / "comm").read_text().strip()
                        except FileNotFoundError:
                            continue
                        if name == "totem-signals":
                            self.assertEqual(notify(proc.pid, int(task.name), signal.SIGWINCH), 0)
                            return
            proc.send_signal(signal.SIGWINCH)

        resize(99, 48)
        self.assertIn(b"\x1b[45;1H", read_until(b"\x1b[46;5H"))
        resize(487, 98)
        wide = read_until(b"\x1b[95;1H")
        self.assertIn(b"\x1b[31;182H", wide)
        self.assertNotIn(b"\x1b[3J", wide)
        frames = read_until(b"\x1b8", 2)
        self.assertIn(b"\x1b7\x1b[31;182H", frames)
        os.write(master, b"Keep my draft")
        stopped = read_until(b"Keep my draft")
        # Starting to type must restore the original resting geometry.
        rest = wide.split(b"\x1b[31;182H", 1)[1].split(b"\x1b[0m", 1)[0]
        self.assertTrue(rest in stopped)
        if select.select([master], [], [], 0.2)[0]:
            self.assertNotIn(b"\x1b7", os.read(master, 8192))
        self.assertFalse(self.server.calls)
        resize(38, 18)
        self.assertNotIn(b"\x1b7", read_until(b"Keep my draft"))
        resize(94, 41, background=True)
        self.assertIn(b"\x1b[38;1H", read_until(b"Keep my draft"))
        prompt(" please")
        task = self.server.calls[0][1]["messages"][-1]["content"]
        self.assertEqual(json.loads(task)["task"], "Keep my draft please")
        resize(158, 44)
        os.write(master, b"next")
        redrawn = read_until(b"next")
        self.assertIn(b"\x1b[41;1H", redrawn)
        if select.select([master], [], [], 0.15)[0]:
            redrawn += os.read(master, 8192)
        self.assertNotIn(b"\x1b7", redrawn.replace(b"\x1b7\x1b[41;1H", b""))
        self.quit(master, proc, b"\x03\x03")

    def test_motion_opt_out_keeps_the_monochrome_header(self):
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        master, proc, prompt = self.interactive(columns=160)
        start = prompt()
        self.assertIn("TotemCLI", start)
        self.assertIn("⣀⣿⣇⡀", start)
        self.assertIn("@ agents", start)
        self.assertFalse(select.select([master], [], [], 0.2)[0])
        status = prompt("/status")
        self.assertNotIn("\x1b7", status.partition("\x1b[?2004h")[0])
        self.assertIn("Agent · solo", status.rpartition("\x1b[J")[2])
        self.quit(master, proc, b"\x03\x03")
        master, proc, prompt = self.interactive(columns=100)
        prompt()
        result = prompt("send without motion").partition("\x1b[?2004l")[2]
        self.assertNotIn("\x1b[0m\x1b8", result)
        self.quit(master, proc)

    def test_welcome_guides_are_local_and_match_the_agent_list(self):
        self.env.pop("NO_COLOR")
        for key, label, command in [("?", "clear draft", "/help"), ("@", "@rust", "Rust")]:
            with self.subTest(key=key):
                master, proc, prompt = self.interactive(columns=120)
                prompt()
                result = prompt(key)
                self.assertIn(label, result)
                self.assertIn(command, result.rpartition("\x1b[J")[2])
                self.assertFalse(self.server.calls)
                self.quit(master, proc, b"\x03\x03")

    def test_welcome_preserves_saved_model_warnings(self):
        self.env.pop("NO_COLOR")
        self.env["HOME"] = str(self.root.parent)
        folder = self.root.parent / ".totemcode"
        folder.mkdir(mode=0o700)
        (folder / "default-model").write_text("invalid")
        master, proc, prompt = self.interactive(columns=100)
        self.assertIn("Ignoring saved model", prompt().rpartition("\x1b[J")[2])
        self.assertFalse(self.server.calls)
        self.quit(master, proc, b"\x03\x03")

    def test_interactive_model_picker_and_saved_launch(self):
        self.env.pop("NO_COLOR")
        self.env.pop("TOTEMCODE_MODEL")
        self.env.pop("TOTEMCODE_ROUTER_URL")
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent))
        for name in ("codex", "claude"):
            exe = self.root.parent / name
            exe.write_text("#!/bin/sh\nexit 95\n")
            exe.chmod(0o700)
        master, proc, prompt = self.interactive(columns=99)
        start = prompt()
        self.assertNotIn("Choose a model", start)
        self.assertIn("Codex CLI  ·  solo  ·  balanced", start)
        self.assertIn("auto backup → Claude Code", start)
        self.assertIn("/settings", start)
        self.assertIn("What should we build?", start)
        self.assertNotIn("╭", start)
        self.assertNotIn("/context", start)
        self.assertNotIn("\x1b[3J", start)
        self.assertIn("\x1b[H", start)
        menu = prompt("/settings")
        self.assertIn("Turn backup off", menu)
        self.assertIn("Save as default", menu)
        menu = prompt("1")
        self.assertIn("Choose a model", menu)
        self.assertIn("\x1b[7m 1 ", menu)
        self.assertIn("Browse server models", menu)
        retry = prompt("9")
        self.assertIn("Choose a listed number", retry)
        self.assertIn("Choose a model", retry)
        os.write(master, b"\x1b[B")
        self.assertIn("\x1b[7m 2 ", prompt())
        os.write(master, b"\r")
        submenu = prompt(wait_for="Claude Code  ·  Choose a model")
        self.assertIn("sonnet", submenu)
        self.assertIn("Enter exact model ID", submenu)
        os.write(master, b"\r")
        chosen = prompt(wait_for="What should we build?")
        self.assertIn("Claude Code  ·  solo  ·  balanced", chosen)
        self.assertIn("\x1b[38;1H", chosen)
        self.assertNotIn("────", chosen)
        self.assertIn("/default to save", chosen)
        self.assertNotIn("no file attached", chosen)
        self.assertIn("Saved cli:claude", prompt("/default"))
        self.quit(master, proc, b"\x03\x03")
        master, proc, prompt = self.interactive(columns=99)
        start = prompt()
        self.assertNotIn("Choose a model", start)
        self.assertIn("Claude Code", start)
        self.assertIn("auto backup → Codex CLI", start)
        self.assertIn("Claude Code", prompt("/sta\t"))
        self.assertIn("Claude Code", prompt("\x1b[A"))
        self.quit(master, proc)
        self.assertFalse(self.server.calls)

    def test_picker_browse_is_explicit_and_hints_stay_local(self):
        self.env.pop("NO_COLOR")
        self.env.pop("TOTEMCODE_MODEL")
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent))
        exe = self.root.parent / "codex"
        exe.write_text("#!/bin/sh\nexit 95\n")
        exe.chmod(0o700)
        master, proc, prompt = self.interactive(columns=38)
        self.assertIn("TotemCLI", prompt())
        self.assertIn("Choose a model", prompt("/model"))
        os.write(master, b"\x1b[B")
        self.assertIn("\x1b[7m 2 ", prompt())
        self.assertFalse(self.server.calls)
        os.write(master, b"\r")
        self.assertIn("2  local-model", prompt(wait_for="2  local-model"))
        self.assertEqual(self.server.calls, [("/v1/models", None)])
        self.assertIn("local-model", prompt("2"))
        # A display-only placeholder must never be accepted by Right or Tab.
        prompt("\x1b[Chello")
        payload = self.server.calls[-1][1]
        self.assertEqual(json.loads(payload["messages"][-1]["content"])["task"], "hello")
        self.assertNotIn("What should we build?", str(payload))
        self.assertNotIn("balanced", str(payload))
        self.quit(master, proc)

    def wizard(self, master, send, marker):
        os.write(master, send)
        output = b""
        deadline = time.monotonic() + 4
        while marker.encode() not in output:
            self.assertTrue(select.select([master], [], [], max(0, deadline - time.monotonic()))[0], output[-350:])
            chunk = os.read(master, 8192)
            self.assertTrue(chunk, f"Terminal closed before {marker}: {output[-350:]!r}")
            output += chunk
        self.assertNotIn(b"test-only-connection", output)
        return output

    def enter_endpoint(self, master):
        self.wizard(master, b"/connect custom\r", "API root including")
        url = self.env["TOTEMCODE_BASE_URL"]
        self.wizard(master, (url + "/\r").encode(), "API key (hidden)")

    def finish_connection(self, master, prompt, send, remember=False):
        if sys.platform == "darwin" or Path("/usr/bin/secret-tool").is_file():
            self.wizard(master, send, "[y/N]")
            send = b"y\r" if remember else b"n\r"
        os.write(master, send)
        output = prompt(wait_for="Connected")
        self.assertNotIn("test-only-connection", output)
        return output

    def test_connect_api_hidden_paste_and_provider_isolation(self):
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent),
                        TOTEMCODE_API_KEY="different-fixture", TOTEMCODE_ROUTER_KEY="local-fixture")
        self.server.api_checks = []
        self.server.catalog = [{"id": "unrelated"}, {"id": "new-model"}, {"id": "test-only-connection"}, {"id": "codex"}]
        master, proc, prompt = self.interactive("--session", "private")
        prompt()
        prompt("private old chat")
        self.server.api_checks.clear()
        self.enter_endpoint(master)
        self.wizard(master, b"\x1b[200~test-only-connection\n\x1b[201~\r", "Model number")
        self.wizard(master, b"/new\r", "1  new-model")
        out = self.finish_connection(master, prompt, b"1\r")
        self.assertIn("session only", out)
        self.assertIn("new-model", prompt("/status"))
        self.assertIn("ok ✓", prompt("test model"))
        self.assertEqual(self.server.calls[-1][1]["model"], "new-model")
        self.assertNotIn("private old chat", str(self.server.calls[-1]))
        prompt("/route test the router")
        self.assertTrue(self.server.saw_fixture_auth)
        self.assertEqual(self.server.api_checks, [
            ("/v1/models", True), ("/v1/chat/completions", True), ("/v1/route", False)])
        self.assertNotIn("test-only-connection", str(self.server.calls))
        self.assertNotIn("test-only-connection", (self.root.parent / ".totemcode" / "private.json").read_text())
        self.assertFalse((self.root.parent / ".totemcode" / "connections").exists())
        self.quit(master, proc)

    def test_connect_cancel_rejection_and_disconnect(self):
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent))
        self.server.api_checks = []
        master, proc, prompt = self.interactive()
        prompt()
        editing = termios.tcgetattr(master)
        self.enter_endpoint(master)
        self.assertFalse(termios.tcgetattr(master)[3] & (termios.ECHO | termios.ICANON | termios.ISIG))
        os.write(master, b"test-only-connection\x03")
        self.assertNotIn("test-only-connection", prompt(wait_for="cancelled"))
        self.assertEqual(termios.tcgetattr(master), editing)
        self.assertFalse(self.server.calls)
        self.wizard(master, b"/connect custom\r", "API root including")
        os.write(master, b"http://example.com/v1\r")
        self.assertIn("Use HTTPS", prompt(wait_for="Use HTTPS"))
        self.assertFalse(self.server.calls)
        self.server.api_reject = 401
        self.enter_endpoint(master)
        os.write(master, b"test-only-connection\r")
        self.assertNotIn("test-only-connection", prompt(wait_for="Access denied"))
        self.assertIn("personal", prompt("/status"))
        del self.server.api_reject
        self.enter_endpoint(master)
        self.wizard(master, b"test-only-connection\r", "Model number")
        self.finish_connection(master, prompt, b"1\r")
        self.assertIn("local-model", prompt("/status"))
        self.assertIn("Disconnected", prompt("/disconnect"))
        prompt("/model previous")
        self.assertIn("ok ✓", prompt("next"))
        self.assertEqual(self.server.api_checks[-1], ("/v1/chat/completions", False))
        self.quit(master, proc)

    @unittest.skipUnless(os.environ.get("TC_TEST_KEYSTORE") == "1", "opt-in disposable OS credential")
    def test_connect_saved_key_relaunch_override_and_removal(self):
        # Use a unique URL and isolated HOME. The only credential is synthetic.
        base = self.env.pop("TOTEMCODE_BASE_URL") + "/" + self.root.parent.name
        self.env.pop("TOTEMCODE_MODEL")
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent))
        if sys.platform == "darwin":
            # An empty HOME has no login keychain. Use a disposable one without
            # changing the user's search list or primary login keychain.
            path = self.root.parent / "Library" / "Keychains" / "login.keychain"
            path.parent.mkdir(parents=True, mode=0o700)
            def security(*args):
                return subprocess.check_output(["/usr/bin/security", *args], env=self.env, timeout=5)
            security("create-keychain", "-p", "", str(path))
            self.addCleanup(security, "delete-keychain", str(path))
            default = security("default-keychain", "-d", "user").decode().strip().strip('"')
            self.assertEqual(Path(default).resolve().parent, path.parent.resolve())
        self.server.api_checks = []
        master, proc, prompt = self.interactive()
        prompt()
        self.wizard(master, b"/connect custom\r", "API root including")
        self.wizard(master, (base + "\r").encode(), "API key (hidden)")
        self.wizard(master, b"test-only-connection\r", "Model number")
        result = self.finish_connection(master, prompt, b"1\r", remember=True)
        self.assertIn("Saved", result)
        self.quit(master, proc)
        folder = self.root.parent / ".totemcode"
        for item in folder.iterdir():
            self.assertNotIn("test-only-connection", item.read_text())
        self.assertEqual(json.loads((folder / "connections").read_text())["active"], base)
        self.env["TOTEMCLI_BASE_URL"] = self.env["TOTEMCODE_ROUTER_URL"] + "/v1"
        master, proc, prompt = self.interactive()
        self.assertNotIn("local-model", prompt())
        prompt("/model explicit")
        self.assertIn("ok ✓", prompt("no stored key here"))
        self.assertFalse(self.server.api_checks[-1][1])
        self.quit(master, proc)
        del self.env["TOTEMCLI_BASE_URL"]
        master, proc, prompt = self.interactive()
        self.assertIn("local-model", prompt())
        self.assertEqual(len(self.server.api_checks), 2)
        self.assertIn("ok ✓", prompt("remembered"))
        self.assertTrue(self.server.api_checks[-1][1])
        self.assertIn("Disconnected", prompt("/disconnect"))
        self.assertEqual(json.loads((folder / "connections").read_text())["servers"], [])
        self.quit(master, proc)
        master, proc, prompt = self.interactive()
        self.assertNotIn("local-model", prompt())
        self.quit(master, proc)

    def test_connect_picker_and_manual_model_without_catalog(self):
        self.env.pop("NO_COLOR")
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent))
        self.server.api_checks = []
        self.server.api_reject = 404
        master, proc, prompt = self.interactive(columns=99)
        prompt()
        self.assertIn("Connect an API", prompt("/settings"))
        menu = prompt("/connect")
        for service in ["OpenAI", "Anthropic", "Gemini", "OpenRouter", "Custom"]:
            self.assertIn(service, menu)
        self.wizard(master, b"5\r", "API root including")
        self.wizard(master, (self.env["TOTEMCODE_BASE_URL"] + "\r").encode(), "API key (hidden)")
        self.wizard(master, b"test-only-connection\r", "Model ID")
        self.finish_connection(master, prompt, b"manual\r")
        prompt("summon agents to check this")
        self.assertEqual(len(self.server.calls), 3)
        self.assertTrue(all(a for _, a in self.server.api_checks))
        self.assertTrue(all(body["model"] == "manual" for _, body in self.server.calls[1:]))
        self.quit(master, proc)

    def test_ctrl_c_confirms_exit_and_preserves_the_draft(self):
        self.env.pop("NO_COLOR")
        master, proc, prompt = self.interactive(columns=100)
        prompt()

        def confirm(keys):
            os.write(master, keys + b"\x03")
            heard = b""
            while b"again within 2s" not in heard:
                self.assertTrue(select.select([master], [], [], 2)[0], heard[-300:])
                heard += os.read(master, 8192)
            self.assertIsNone(proc.poll())

        confirm(b"keep this")
        confirm(b" draft")
        time.sleep(2.1)
        confirm(b"")
        os.write(master, b"\r")
        self.assertIn("ok ✓", prompt(wait_for="ok ✓"))
        task = json.loads(self.server.calls[0][1]["messages"][-1]["content"])["task"]
        self.assertEqual(task, "keep this draft")
        confirm(b"")
        self.quit(master, proc, b"\x03")

    def test_ctrl_c_interrupt_then_exit(self):
        self.env.pop("NO_COLOR")
        master, proc, prompt = self.interactive(columns=100)
        prompt()
        os.write(master, b"slow call\r")
        deadline = time.monotonic() + 3
        while not self.server.waiting.is_set():
            self.assertLess(time.monotonic(), deadline)
            if select.select([master], [], [], 0.01)[0]:
                os.read(master, 8192)
        proc.send_signal(signal.SIGINT)
        stopped = prompt(wait_for="Interrupted locally")
        self.assertIn("again within 2s", stopped)
        self.quit(master, proc, b"\x03")
        flags = termios.tcgetattr(master)[3]
        self.assertTrue(flags & termios.ECHO and flags & termios.ICANON and flags & termios.ISIG)

    def test_double_ctrl_c_quits_with_empty_or_nonempty_draft(self):
        for line in [b"", b"partly typed"]:
            master, proc, prompt = self.interactive()
            self.assertIn("Ctrl+C", prompt())
            if line:
                os.write(master, line)
                self.assertTrue(select.select([master], [], [], 1)[0])
            self.quit(master, proc, b"\x03\x03")
        self.assertFalse(self.server.calls)

    def test_double_escape_clears_multiline_draft_only(self):
        master, proc, prompt = self.interactive()
        prompt()
        prompt("original conversation")
        os.write(master, b"\x1b[200~discard me\nsecond line\x1b[201~")
        for _ in range(2):
            time.sleep(0.06)
            os.write(master, b"\x1b")
        prompt()  # wait for the cleared composer to redraw
        prompt("new draft")
        self.assertEqual(len(self.server.calls), 2)
        self.assertIn("original conversation", str(self.server.calls[-1]))
        self.assertNotIn("discard me", str(self.server.calls[-1]))
        self.assertEqual(
            json.loads(self.server.calls[-1][1]["messages"][-1]["content"])["task"],
            "new draft",
        )
        self.quit(master, proc)

    def test_typeahead_after_escape_keeps_the_first_character(self):
        master, proc, prompt = self.interactive()
        prompt()
        for gap in (0, 0.20):
            os.write(master, b"\x1b[200~old draft\nsecond line\x1b[201~\x1b")
            if gap:
                time.sleep(gap)
            prompt("\x1bnew draft")
            self.assertEqual(
                json.loads(self.server.calls[-1][1]["messages"][-1]["content"])["task"],
                "new draft",
            )
        self.assertIn("Agent · solo", prompt("discard\x1b\x1b/status"))
        self.assertEqual(len(self.server.calls), 2)
        self.assertNotIn("old draft", str(self.server.calls))
        self.quit(master, proc)

    def test_menu_history_and_private_default(self):
        self.env["HOME"] = str(self.root.parent)
        del self.env["TOTEMCODE_MODEL"]
        # Discovery must never execute the adapter or depend on the user's login.
        adapter = self.root.parent / "codex"
        adapter.write_text("#!/bin/sh\nexit 95\n")
        adapter.chmod(0o700)
        self.env["PATH"] = str(self.root.parent)
        master, proc, prompt = self.interactive()
        self.assertIn("Codex CLI", prompt())
        self.assertIn("Codex CLI", prompt("/status"))
        self.assertIn("codex", prompt("/sta\t"))
        self.assertIn("Codex CLI", prompt("\x1b[A"))
        self.assertEqual(self.server.calls, [])
        self.assertIn("/models for server models", prompt("/model"))
        self.assertFalse(self.server.calls)
        self.assertIn("2  local-model", prompt("/models"))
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
        fresh = prompt()
        self.assertIn("Codex CLI", fresh)
        self.assertNotIn("local-model", fresh)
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
        self.assertIn("TotemCLI  v", prompt())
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
