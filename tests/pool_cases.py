"""Two independent loopback providers deliberately advertise the same ID."""
import json
import os
import subprocess
import sys
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Worker(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def respond(self, result, status=200):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        for k, v in self.server.hints.items():
            self.send_header(k, str(v))
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())

    def authenticated(self):
        expected = "Bearer " + self.server.key if self.server.key else None
        ok = self.headers.get("Authorization") == expected
        self.server.auth.append(ok)
        if not ok:
            self.respond({}, 401)
        return ok

    def do_GET(self):
        if self.authenticated():
            self.respond({"data": [{"id": "same-id"}]})

    def do_POST(self):
        if not self.authenticated():
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append(body)
        if self.server.barrier:
            self.server.barrier.wait(timeout=2)
        if self.server.status != 200:
            self.respond({"error": {"code": "synthetic"}}, self.server.status)
            return
        time.sleep(self.server.delay)
        answer = self.server.answer or f"reply from {self.server.name}"
        self.respond({"choices": [{"message": {"content": answer}}]})


class PoolTests:
    def worker(self, name, keyless=False):
        endpoint = ThreadingHTTPServer(("127.0.0.1", 0), Worker)
        endpoint.name = name
        endpoint.key = "" if keyless else "fixture-" + name
        endpoint.url = f"http://127.0.0.1:{endpoint.server_port}/v1"
        endpoint.status = 200
        endpoint.delay = 0
        endpoint.answer = ""
        endpoint.calls = []
        endpoint.auth = []
        endpoint.hints = {}
        endpoint.barrier = None
        threading.Thread(target=endpoint.serve_forever, args=(0.02,), daemon=True).start()
        self.addCleanup(endpoint.server_close)
        self.addCleanup(endpoint.shutdown)
        return endpoint

    def add_worker(self, master, prompt, endpoint, alias, save=False, menu=False):
        if menu:
            self.assertIn("Add a model", prompt("/pool"))
            self.assertIn("Custom OpenAI", prompt("1"))
            self.wizard(master, b"5\r", "Alias")
            self.wizard(master, (alias + "\r").encode(), "API root including")
        else:
            self.wizard(master, f"/connect custom @{alias}\r".encode(), "API root including")
        self.wizard(master, (endpoint.url + "\r").encode(), "API key (hidden)")
        self.wizard(master, (endpoint.key + "\r").encode(), "Model number")
        send = b"1\r"
        out = ""
        if not endpoint.key or sys.platform == "darwin" or Path("/usr/bin/secret-tool").is_file():
            out = self.wizard(master, send, "[y/N]").decode()
            send = b"yes\r" if save else b"n\r"
        os.write(master, send)
        out += prompt(wait_for="Connected @" + alias)
        if endpoint.key:
            self.assertNotIn(endpoint.key, out)
        self.assertTrue(endpoint.auth[-1])
        if save:
            self.assertIn("saved", out)

    def start_pool(self, external=False, keyless=False, decorated=False):
        self.env["HOME"] = str(self.root.parent)
        if not external:
            self.env.pop("TOTEMCODE_ROUTER_URL", None)
        if decorated:
            self.env.pop("NO_COLOR")
        one = self.worker("first", keyless)
        two = self.worker("second", keyless)
        master, proc, prompt = self.interactive(columns=99)
        prompt()
        self.add_worker(master, prompt, one, "fast", menu=decorated)
        self.add_worker(master, prompt, two, "builder")
        return master, proc, prompt, one, two

    def test_pool_same_id_two_keys_concurrent_and_direct(self):
        m, p, ask, a, b = self.start_pool()
        self.assertIn("reply from first", ask("@fast what is 3+2"))
        self.assertIn("reply from second", ask("@builder build this"))
        a.barrier = b.barrier = threading.Barrier(2)
        both = ask("/summon @fast @builder compare approaches")
        for w in (a, b):
            self.assertIn("reply from " + w.name, both)
            self.assertEqual(w.auth, [True] * 3)
            self.assertEqual([x["model"] for x in w.calls], ["same-id"] * 2)
            self.assertNotIn(w.key, str(w.calls))
        self.assertFalse(self.server.calls)
        self.assertIn("Disconnected @fast", ask("/disconnect @fast"))
        self.assertIn("Unknown profile", ask("@fast hello"))
        b.barrier = None
        self.assertIn("reply from second", ask("@builder still here"))
        self.quit(m, p)

    def test_pool_local_route_preview_and_context_gate(self):
        m, p, ask, a, b = self.start_pool()
        self.assertIn("@fast", ask("/route summarize"))
        self.assertIn("@builder", ask("/route implement the feature"))
        self.assertFalse(a.calls or b.calls or self.server.calls)
        ask("/agent auto")
        self.assertIn("reply from first", ask("summarize"))
        self.assertIn("reply from second", ask("refactor the storage module"))
        self.assertIn("1024 ctx", ask("/pool @fast context=1024"))
        (self.root / "big.txt").write_text("z" * 5000)
        ask("/open big.txt")
        self.assertIn("@builder", ask("/route summarize"))
        self.assertIn("reply from second", ask("summarize"))
        self.assertEqual((len(a.calls), len(b.calls)), (1, 2))
        self.assertFalse(self.server.calls)
        self.quit(m, p)

    def test_pool_tune_cost_latency_and_call_budget(self):
        m, p, ask, a, b = self.start_pool()
        ask("/pool @fast role=general cost=5")
        ask("/pool @builder role=general cost=90")
        self.assertIn("@fast", ask("/route example"))
        ask("/pool @builder cost=5")
        a.delay = 0.35
        ask("@fast measure")
        ask("@builder measure")
        self.assertIn("@builder", ask("/route example"))
        ask("/pool @builder limit=1")
        self.assertIn("@fast", ask("/route example"))
        self.assertIn("rate limited", ask("@builder pinned"))
        self.assertEqual(len(b.calls), 1)
        self.assertIn("positive", ask("/pool @fast context=0"))
        self.assertIn("0 calls left", ask("/pool list"))
        self.quit(m, p)

    def test_pool_usage_handoff_has_no_transcript_or_key_then_skips_exhausted(self):
        m, p, ask, a, b = self.start_pool()
        ask("/model @fast")
        ask("remember a project goal")
        ask("private chat in the middle")
        ask("latest instruction")
        a.status = 429
        reply = ask("continue")
        self.assertIn("usage limit", reply)
        self.assertIn("reply from second", reply)
        self.assertEqual(len(b.calls), 1)
        compact = str(b.calls[0])
        for s in ["private chat in the middle", a.key, b.key, "reply from first"]:
            self.assertNotIn(s, compact)
        for s in ["remember a project goal", "latest instruction", "continue"]:
            self.assertIn(s, compact)
        self.assertIn("@builder", ask("/route simple"))
        self.assertTrue(all(a.auth + b.auth))
        self.quit(m, p)

    def test_pool_auto_handoff_and_headers_do_not_cross_on_auth_or_pin(self):
        m, p, ask, a, b = self.start_pool()
        ask("/agent auto")
        a.status = 401
        self.assertIn("Access denied", ask("hello"))
        self.assertFalse(b.calls)
        a.status = 429
        reply = ask("another question")
        self.assertIn("reply from second", reply)
        self.assertIn("usage limit", reply)
        b.hints = {"x-ratelimit-remaining-requests": 0}
        self.assertIn("reply from second", ask("hello again"))
        self.assertIn("No eligible pool member", ask("/route hello"))
        self.assertEqual((len(a.calls), len(b.calls)), (2, 2))
        self.assertIn("rate limited", ask("@fast simple"))
        self.assertEqual(len(b.calls), 2)
        self.quit(m, p)

    def test_pool_external_router_only_eligible_profiles_no_endpoint_or_secrets(self):
        self.env["TOTEMCODE_ROUTER_KEY"] = "local-fixture"
        m, p, ask, a, b = self.start_pool(external=True)
        self.server.choice = {"agentId": "builder", "abstained": False}
        ask("/pool @fast context=200")
        self.assertIn("reply from second", ask("@auto implement a feature"))
        [(path, request)] = self.server.calls
        self.assertEqual(path, "/v1/route")
        self.assertTrue(self.server.saw_fixture_auth)
        self.assertEqual([c["id"] for c in request["candidates"]], ["builder"])
        for word in [a.url, b.url, a.key, b.key, "same-id"]:
            self.assertNotIn(word, str(request))
        self.server.choice = {"agentId": "fast", "abstained": False}
        ask("@auto summarize now")
        self.assertEqual((len(a.calls), len(b.calls)), (0, 1))
        self.quit(m, p)

    def test_pool_menu_rebuilds_live_agent_completion_keyless_no_inheritance(self):
        self.env["TOTEMCODE_API_KEY"] = "different-fixture"
        m, p, ask, a, b = self.start_pool(decorated=True, keyless=True)
        self.wizard(m, b"@fa", "@fast")
        self.assertIn("reply from first", ask("\t this worked", wait_for="reply from first"))
        self.assertIn("reply from second", ask("@builder check this"))
        self.assertTrue(all(a.auth + b.auth))
        self.assertFalse(self.server.calls)
        self.quit(m, p)

    def test_pool_model_tuning_relaunch_and_scripted_agents(self):
        self.env["HOME"] = str(self.root.parent)
        self.env.pop("TOTEMCODE_MODEL")
        self.env.pop("TOTEMCODE_ROUTER_URL")
        a = self.worker("one", True)
        m, p, ask = self.interactive()
        ask()
        self.add_worker(m, ask, a, "local", save=True)
        ask("/pool @local model=changed context=8192")
        self.assertIn("Saved", ask("/default auto"))
        self.quit(m, p)
        m, p, ask = self.interactive()
        self.assertIn("Auto", ask())
        self.assertIn("reply from one", ask("test after relaunch"))
        self.quit(m, p)
        self.assertIn("reply from one", self.run_cli("--model", "@local", "explicit selection"))
        self.assertIn("reply from one", self.run_cli("@local", "direct selection"))
        self.assertEqual([x["model"] for x in a.calls], ["changed"] * 3)
        self.assertEqual(json.loads(self.run_cli("--route", "small request"))["agentId"], "local")

    @unittest.skipUnless(os.environ.get("TC_TEST_KEYSTORE") == "1" and sys.platform == "darwin",
                         "opt-in disposable macOS keychain")
    def test_pool_persists_two_keys_in_disposable_store_only(self):
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent))
        path = self.root.parent / "Library/Keychains/login.keychain"
        path.parent.mkdir(parents=True, mode=0o700)
        def security(*args):
            return subprocess.check_output(["/usr/bin/security", *args], env=self.env, timeout=5)
        security("create-keychain", "-p", "", str(path))
        self.addCleanup(security, "delete-keychain", str(path))
        self.assertEqual(Path(security("default-keychain", "-d", "user").decode().strip().strip('"')).resolve().parent,
                         path.parent.resolve())
        a, b = self.worker("save-one"), self.worker("save-two")
        m, p, ask = self.interactive()
        ask()
        self.add_worker(m, ask, a, "one", save=True)
        self.add_worker(m, ask, b, "two", save=True)
        self.quit(m, p)
        for item in (self.root.parent / ".totemcode").iterdir():
            for secret in (a.key, b.key):
                self.assertNotIn(secret, item.read_text())
        m, p, ask = self.interactive()
        ask()
        self.assertIn("reply from save-one", ask("@one hi"))
        self.assertIn("reply from save-two", ask("@two hi"))
        ask("/disconnect @one")
        self.quit(m, p)
        self.assertIn("reply from save-two", self.run_cli("@two", "hi"))
        self.run_cli("@one", "hi", success=False)
        self.assertEqual(a.auth, [True, True])
        self.assertEqual(b.auth, [True, True, True])

    def test_pool_conversation_uses_same_model_history_then_compact_handoff(self):
        m, p, ask, a, b = self.start_pool()
        ask("/agent auto")
        ask("Support older clients")
        ask("private draft only")
        ask("Always use integers")
        self.assertIn("private draft only", str(a.calls[-1]))
        self.assertIn("reply from first", str(a.calls[-1]))
        self.assertIn("reply from second", ask("implement the ledger"))
        handoff = str(b.calls[-1])
        self.assertIn("Support older clients", handoff)
        self.assertIn("Always use integers", handoff)
        self.assertNotIn("private draft only", handoff)
        self.assertNotIn("reply from first", handoff)
        ask("implement a second entry")
        self.assertIn("reply from second", str(b.calls[-1]))
        self.assertIn("implement the ledger", str(b.calls[-1]))
        ask("@fast one-off")
        self.assertNotIn("reply from second", str(a.calls[-1]))
        self.assertIn("reply from second", ask("build the third entry"))
        self.assertNotIn("one-off", str(b.calls[-1]))
        self.quit(m, p)

    def test_pool_installed_cli_profiles_and_api_worker_together(self):
        bins = self.mock_native_pair()
        a = self.worker("server")
        m, p, ask = self.interactive()
        ask()
        for cli, name in [("codex", "builder"), ("claude", "review")]:
            self.wizard(m, f"/connect {cli} @{name}\r".encode(), "[y/N]")
            ask("n", wait_for="Connected @" + name)
        self.add_worker(m, ask, a, "fast")
        for task in ["what is a suffix tree", "preview the changelog"]:
            self.assertIn("@fast", ask("/route " + task))
        self.assertIn("@review", ask("/route review this parser"))
        self.assertIn("@builder", ask("/route implement a parser"))
        self.assertFalse((bins / "requests").exists())
        self.assertFalse(a.calls)
        ask("/agent auto")
        self.assertIn("claude answered", ask("review this parser"))
        self.assertIn("codex answered", ask("implement a parser"))
        self.assertIn("reply from server", ask("summarize"))
        out = ask("/summon @review @fast compare this")
        self.assertIn("claude answered", out)
        self.assertIn("reply from server", out)
        self.assertNotIn(a.key, (bins / "requests").read_text())
        self.quit(m, p)

    def test_pool_reviewed_edit_and_usage_opt_out(self):
        m, p, ask, a, b = self.start_pool()
        ask("/agent auto")
        ask("/open add.rs")
        b.answer = json.dumps(dict(before="left - right", after="left + right"))
        reply = ask("/edit fix addition")
        self.assertIn("left + right", reply)
        self.assertEqual(self.file.read_text(), self.original)
        ask("/apply")
        self.assertIn("left + right", self.file.read_text())
        ask("/backup off")
        a.status = 429
        self.assertIn("rate limited", ask("explain"))
        self.assertEqual(len(b.calls), 1)
        self.quit(m, p)

    def test_pool_save_after_trying_and_prevent_silent_rebinding(self):
        m, p, ask, a, b = self.start_pool(keyless=True)
        self.assertIn("/pool save", ask("/default auto"))
        ask("/pool save @builder")
        ask("/pool save @fast")
        ask("/default auto")
        self.quit(m, p)
        self.env.pop("TOTEMCODE_MODEL")
        m, p, ask = self.interactive("--session", "bound")
        self.assertIn("Auto", ask())
        self.assertIn("bound to its pool", ask("/pool @builder cost=10"))
        self.assertIn("reply from first", ask("small question"))
        self.quit(m, p)
        m, p, ask = self.interactive()
        ask()
        ask("/pool @builder model=new-id")
        self.quit(m, p)
        self.run_cli("--resume", "bound", "do not send", success=False)
        self.assertEqual((len(a.calls), len(b.calls)), (1, 0))
