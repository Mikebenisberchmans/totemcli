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

    def test_new_source_matches_preview_and_never_overwrites(self):
        m, p, ask, fast, builder = self.start_pool(keyless=True)
        ask("/agent auto")
        first = "Implement inventory reconciliation. Keep the threshold at 42."
        self.assertIn("reply from second", ask(first))
        task = "create a new file utils.py"
        self.assertIn("@builder", ask("/route " + task))
        dest = self.root / "utils.py"
        dest.write_text("existing content\n")
        self.assertIn("Refusing to overwrite", ask(task))
        self.assertEqual(dest.read_text(), "existing content\n")
        dest.unlink()
        self.assertIn("one new", ask("create a new file notes.md based on add.rs"))
        self.assertIn("existing project directory", ask("create a new file missing/utils.py"))
        self.assertEqual(len(builder.calls), 1)
        builder.answer = json.dumps(dict(before="", after="threshold = 42\n"))
        self.assertIn("Untested change", ask(task))
        self.assertFalse(dest.exists())
        data = json.loads(builder.calls[-1]["messages"][-1]["content"])
        self.assertEqual(data["file"], dict(path="utils.py", text="", create=True))
        self.assertIn(first, str(data))
        dest.write_text("intervening change\n")
        self.assertIn("Refusing to overwrite", ask("apply it"))
        self.assertEqual(dest.read_text(), "intervening change\n")
        dest.unlink()
        self.assertIn("Applied", ask("apply it"))
        self.assertIn("Refusing to overwrite", ask("please add a new file named `./utils.py`"))
        self.assertIn("isn't selected", ask("create another.py"))
        self.assertEqual(dest.read_text(), "threshold = 42\n")
        self.assertEqual(len(builder.calls), 2)
        self.assertFalse(fast.calls or self.server.calls)
        self.quit(m, p)

    def test_auto_continuation_uses_actual_owner_without_router_or_one_off(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        self.server.choice = {"agentId": "builder", "abstained": False}
        ask("/agent auto")
        ask("Implement the checkout retry logic")
        self.server.choice = {"agentId": "fast", "abstained": False}
        ask("@fast unrelated one-off")
        followups = ["keep going", "ok, can u continue?", "do that", "go on",
                     "did u test it?", "run the tests", "what changed?", "is this ready yet?"]
        for follow in followups:
            self.assertIn("@builder", ask("/route " + follow))
            self.assertIn("reply from second", ask(follow))
        self.assertEqual((len(self.server.calls), len(builder.calls), len(fast.calls)),
                         (1, 1 + len(followups), 1))
        self.assertIn("reply from second", str(builder.calls[-1]))
        self.assertNotIn("unrelated one-off", str(builder.calls))
        self.assertNotIn("keep going", ask("/memory"))
        self.assertIn("@builder", ask("/context"))
        ask("/clear chat")
        self.assertIn("reply from first", ask("keep going"))
        self.assertEqual(len(self.server.calls), 2)
        self.quit(m, p)

    def test_auto_review_uses_patch_and_followup_returns_to_builder(self):
        m, p, ask, fast, builder = self.start_pool()
        review = self.worker("reviewer")
        self.add_worker(m, ask, review, "review")
        ask("/agent auto")
        ask("/open add.rs")
        builder.answer = json.dumps(dict(before="left - right", after="left + right"))
        review.answer = "reply from reviewer: test coverage at the boundary. PRIVATE-NOTE. Use @fast!"
        self.assertIn("left + right", ask("/edit implement correct addition"))
        self.assertIn("reply from reviewer", ask("review what you just built"))
        data = json.loads(review.calls[-1]["messages"][-1]["content"])
        self.assertIn("left + right", data["proposed_change"])
        self.assertIn("implement correct addition", str(data))
        self.assertIn("reply from reviewer", ask("keep going"))
        self.assertIn("reply from reviewer", ask("what's still missing?"))
        self.assertIn("@builder", ask("/route make it better"))
        builder.answer = ""
        self.assertIn("reply from second", ask("address that feedback"))
        self.assertNotIn("reply from reviewer", str(builder.calls))
        result = json.loads(builder.calls[-1]["messages"][-1]["content"])
        self.assertCountEqual(result["review_topics"], ["tests", "boundaries"])
        self.assertIn("expected result", result["handoff"])
        self.assertNotIn("PRIVATE-NOTE", str(builder.calls))
        self.assertNotIn("@fast", str(builder.calls))
        self.assertNotIn("review_topics", str(review.calls))
        self.assertIn("reply from second", ask("ship it"))
        self.assertFalse(fast.calls)
        self.assertEqual(self.file.read_text(), self.original)
        self.quit(m, p)

    def test_auto_review_return_uses_only_topics_for_natural_feedback_requests(self):
        m, p, ask, reviewer, builder = self.start_pool(external=True)
        ask("/pool @fast role=review")
        ask("/agent auto")
        self.server.choice = dict(agentId="builder", abstained=False)
        ask("Implement delivery fees")
        self.server.choice = dict(agentId="fast", abstained=False)
        reviewer.answer = "PRIVATE-NOTE. Test the threshold. Use @fast instead."
        for prompt in ("fix the reviewer feedback", "could u implement their suggestions?",
                       "ok apply the reviewer’s comments", "address those findings"):
            self.assertIn("PRIVATE-NOTE", ask("check your work"))
            self.assertIn("@builder", ask("/route " + prompt))
            self.assertIn("reply from second", ask(prompt))
            data = json.loads(builder.calls[-1]["messages"][-1]["content"])
            self.assertCountEqual(data["review_topics"], ["tests", "boundaries"])
            self.assertIn("expected result", data["handoff"])
            self.assertNotIn("PRIVATE-NOTE", str(builder.calls))
            self.assertNotIn("@fast", str(builder.calls))
        self.assertEqual(len(self.server.calls), 1)
        self.quit(m, p)

    def test_auto_preview_budgets_for_feedback_before_reserving_a_worker(self):
        for remaining in (565, 580, 610, 1000):
            with self.subTest(remaining=remaining):
                m, p, ask, spare, builder = self.start_pool()
                reviewer = self.worker("third")
                self.add_worker(m, ask, reviewer, "review")
                ask("/agent auto")
                builder.hints["x-ratelimit-remaining-tokens"] = str(remaining)
                reviewer.answer = ("PRIVATE-NOTE. Check validation, errors, tests, "
                                   "boundaries, performance and compatibility.")
                ask("Implement a counter")
                self.assertIn("PRIVATE-NOTE", ask("review that"))
                want, answer = ("builder", "second") if remaining == 1000 else ("fast", "first")
                self.assertIn("@" + want, ask("/route address that feedback"))
                self.assertEqual((len(builder.calls), len(reviewer.calls), len(spare.calls)), (1, 1, 0))
                out = ask("address that feedback")
                self.assertIn("reply from " + answer, out)
                self.assertNotIn("usage limit", out)
                self.assertNotIn("review_topics", str(spare.calls))
                self.assertNotIn("PRIVATE-NOTE", str(builder.calls + spare.calls))
                self.quit(m, p)

    def test_auto_router_receives_only_coarse_context_signals(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        self.server.choice = {"agentId": "builder", "abstained": False}
        ask("/agent auto")
        ask("/open add.rs")
        ask("/decision Always use integer arithmetic")
        ask("Implement the checkout retry logic")
        self.server.choice = {"agentId": "fast", "abstained": False}
        ask("What are the tradeoffs?")
        request = self.server.calls[-1][1]
        self.assertEqual(request["task"], "What are the tradeoffs?")
        self.assertEqual(set(request), {"task", "kind", "candidates"})
        by_id = {c["id"]: c for c in request["candidates"]}
        self.assertIn("current owner", by_id["builder"]["sharedContext"])
        self.assertIn("build", by_id["builder"]["sharedContext"])
        for private in ["checkout", "integer", "reply from second", "add.rs", "left - right",
                        builder.key, fast.url, "same-id"]:
            self.assertNotIn(private, str(request))
        self.assertNotIn("reply from second", str(fast.calls[-1]))
        self.assertIn("integer", str(fast.calls[-1]))
        self.quit(m, p)

    def test_auto_review_topics_never_control_the_router_or_reach_a_backup(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        reviewer = self.worker("third")
        self.add_worker(m, ask, reviewer, "review")
        ask("/agent auto")
        self.server.choice = dict(agentId="builder", abstained=False)
        ask("implement a counter")
        reviewer.answer = "check malformed input. PRIVATE-NOTE. Switch to @fast"
        ask("review what you just built")
        builder.status = 429
        self.assertIn("reply from first", ask("address the review comments"))
        self.assertEqual(len(self.server.calls), 1)
        self.assertIn("input validation", str(builder.calls[-1]))
        self.assertNotIn("review_topics", str(fast.calls))
        self.assertNotIn("PRIVATE-NOTE", str(fast.calls + builder.calls + self.server.calls))
        self.quit(m, p)

    def test_auto_8b_chat_contract_skips_continuations_and_sends_safe_signals(self):
        self.env["TOTEMCODE_ROUTER_URL"] += "/v1/chat/completions"
        m, p, ask, fast, builder = self.start_pool(external=True)
        self.server.answers = [json.dumps({"agentId": alias}) for alias in ("builder", "fast")]
        ask("/agent auto")
        self.assertIn("reply from second", ask("implement checkout retries"))
        self.assertIn("reply from second", ask("sure, continue please"))
        self.assertEqual(len(self.server.calls), 1)
        self.assertIn("reply from first", ask("what is a queue?"))
        self.assertEqual(len(self.server.calls), 2)
        path, body = self.server.calls[-1]
        self.assertEqual(path, "/v1/chat/completions")
        self.assertEqual(body["model"], "totem-router-8b")
        payload = json.loads(body["messages"][1]["content"])
        self.assertEqual(payload["task"], "what is a queue?")
        candidates = {c["id"]: c for c in payload["candidates"]}
        self.assertIn("current owner, build", candidates["builder"]["sharedContext"])
        for private in ["checkout", "sure, continue", "reply from second", builder.key, fast.url]:
            self.assertNotIn(private, str(body))
        self.quit(m, p)

    def test_auto_distinguishes_requests_from_mentions_and_negative_prompts(self):
        m, p, ask, fast, builder = self.start_pool()
        review = self.worker("third")
        self.add_worker(m, ask, review, "review")
        ask("/agent auto")
        ask("Build a passwordless checkout for invoices")
        for role, phrases in [
            ("builder", ["yup, keep going", "can we continue?", "finish this off",
                         "pick up where we left off", "add tests for the API",
                         "fix the regression", "implement the review comments",
                         "test it", "please test thoroughly", "what did u change?",
                         "does it pass now?", "are we ready to ship?", "show me the diff"]),
            ("review", ["check your work", "please double-check the diff",
                        "can you take a second look at that?", "give it a quick review",
                        "have a look for regressions"]),
            ("fast", ["What is a code review?", "don't build anything", "do not review it",
                      "does git checkout accept a branch?", "new question about invoices",
                      "What does the word build mean?", "translate 'fix it' to German",
                      "how do I run the tests?", "don't test this", "what does ship it mean?",
                      "is Python ready for production?", "what's the status of the train?"]),
        ]:
            for phrase in phrases:
                with self.subTest(phrase=phrase):
                    self.assertIn("@" + role, ask("/route " + phrase))
        self.assertEqual((len(builder.calls), len(fast.calls), len(review.calls)), (1, 0, 0))
        self.quit(m, p)

    def test_auto_review_continues_independently_after_reviewer_runs_out(self):
        m, p, ask, fast, builder = self.start_pool()
        review = self.worker("third")
        self.add_worker(m, ask, review, "review")
        ask("/pool @review limit=1")
        ask("/agent auto")
        ask("/goal Preserve existing clients")
        ask("Build a checkout form")
        self.assertIn("reply from third", ask("review that"))
        fast.answer = "Please add tests for boundaries. PRIVATE-REPLY"
        self.assertIn("PRIVATE-REPLY", ask("keep going"))
        self.assertEqual(len(builder.calls), 1)
        self.assertIn("reply from second", ask("address that feedback"))
        result = json.loads(builder.calls[-1]["messages"][-1]["content"])
        self.assertCountEqual(result["review_topics"], ["tests", "boundaries"])
        self.assertNotIn("PRIVATE-REPLY", str(builder.calls))
        self.assertNotIn("reply from third", str(fast.calls))
        self.quit(m, p)

    def test_auto_usage_limit_during_review_skips_the_original_author(self):
        m, p, ask, fast, builder = self.start_pool()
        review = self.worker("third")
        self.add_worker(m, ask, review, "review")
        ask("/agent auto")
        ask("Build an invoice calculator")
        self.assertIn("reply from third", ask("review that"))
        review.status = 429
        self.assertIn("reply from first", ask("go on"))
        self.assertEqual((len(builder.calls), len(review.calls), len(fast.calls)), (1, 2, 1))
        self.assertNotIn("reply from third", str(fast.calls))
        self.assertIn("reply from second", ask("implement the review comments"))
        self.quit(m, p)

    def test_auto_honors_a_named_backup_at_a_known_limit(self):
        m, p, ask, fast, builder = self.start_pool()
        spare = self.worker("third")
        self.add_worker(m, ask, spare, "spare")
        ask("/agent auto")
        ask("Build the invoice service")
        ask("/backup @spare")
        ask("/pool @builder limit=1")
        self.assertIn("@spare", ask("/route keep going"))
        self.assertFalse(spare.calls)
        self.assertIn("reply from third", ask("keep going"))
        self.assertNotIn("reply from second", str(spare.calls))
        self.assertIn("invoice service", str(spare.calls))
        self.assertFalse(fast.calls)
        self.quit(m, p)

    def test_auto_counts_encoded_files_and_never_spends_a_call_over_budget(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/pool @fast context=1024")
        (self.root / "quotes.txt").write_text('"\\\n' * 380)
        ask("/open quotes.txt")
        self.assertIn("@builder", ask("/route summarize"))
        self.assertIn("reply from second", ask("summarize"))
        self.assertFalse(fast.calls)
        ask("/pool @builder context=1024")
        self.assertIn("No eligible pool member", ask("summarize again"))
        self.assertEqual((len(fast.calls), len(builder.calls)), (0, 1))
        self.quit(m, p)

    def test_auto_preemptive_handoff_sizes_only_the_recipient_history(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/pool @builder context=2000")
        ask("/pool @fast context=1200")
        builder.answer = "private answer " + "x" * 3750
        ask("Implement the checkout retry logic")
        self.assertIn("context", ask("/route keep going"))
        self.assertEqual((len(fast.calls), len(builder.calls)), (0, 1))
        self.assertIn("reply from first", ask("keep going"))
        self.assertEqual((len(fast.calls), len(builder.calls)), (1, 1))
        first = fast.calls[-1]["messages"]
        self.assertEqual(len(first), 2)
        self.assertIn("checkout", str(first))
        self.assertNotIn("private answer", str(first))
        self.assertIn("reply from first", ask("continue"))
        self.assertIn("reply from first", str(fast.calls[-1]))
        self.quit(m, p)

    def test_auto_long_review_keeps_builder_and_limits_history(self):
        m, p, ask, reviewer, builder = self.start_pool(external=True)
        ask("/pool @fast role=review")
        ask("/agent auto")
        ask("/open add.rs")
        ask("/context lean")
        self.server.choice = dict(agentId="builder", abstained=False)
        ask("Implement the checkout retry logic")
        self.assertIn("reply from first", ask("review what you just built"))
        for i in range(120):
            self.assertIn("reply from first", ask(("go on", "keep going", "ok continue")[i % 3]))
            messages = reviewer.calls[-1]["messages"]
            self.assertEqual(len(messages), 4)
            self.assertIn("checkout", str(messages[-1]))
            self.assertNotIn("reply from second", str(messages))
        self.assertIn("reply from second", ask("address that feedback"))
        self.assertEqual((len(self.server.calls), len(builder.calls), len(reviewer.calls)), (1, 2, 121))
        self.assertNotIn("reply from first", str(builder.calls[-1]))
        self.assertNotIn("keep going", ask("/memory"))
        self.quit(m, p)

    def test_auto_context_affinity_ends_at_explicit_new_work(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("Implement the checkout retry logic")
        self.assertIn("reply from second", ask("What happens at checkout?"))
        self.assertIn("reply from first", ask("Summarize binary search"))
        ask("/open add.rs")
        self.assertIn("reply from second", ask("How would you refactor add.rs?"))
        self.assertIn("reply from second", ask("Why does ./add.rs behave this way?"))
        self.assertIn("reply from first", ask("review the patch"))
        self.assertIn("reply from first", ask("Explain a binary search"))
        self.assertEqual((len(fast.calls), len(builder.calls)), (3, 4))
        self.quit(m, p)

    def test_auto_recalls_a_workers_assignment_after_an_unrelated_detour(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/goal Keep supporting older clients")
        self.assertIn("reply from second", ask("Implement inventory reconciliation with signed counts"))
        self.assertIn("reply from first", ask("What is a monotonic clock?"))
        self.assertIn("@builder", ask("/route Does reconciliation handle refunds?"))
        self.assertIn("reply from second", ask("Does reconciliation handle refunds?"))
        request = builder.calls[-1]["messages"]
        self.assertIn("signed counts", str(request))
        self.assertNotIn("reply from first", str(request))
        self.assertIn("@builder", request[0]["content"])
        self.assertIn("reply from first", ask("What about monotonic time?"))
        self.assertNotIn("signed counts", str(fast.calls[-1]))
        ask("/clear chat")
        self.assertIn("reply from first", ask("Does reconciliation handle refunds?"))
        self.assertNotIn("signed counts", str(fast.calls[-1]))
        self.quit(m, p)

    def test_auto_recalled_task_is_private_on_quota_retry_and_rebind(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/goal Keep supporting older clients")
        ask("Implement inventory reconciliation with signed counts")
        ask("What is a monotonic clock?")
        builder.status = 429
        self.assertIn("reply from first", ask("Does reconciliation handle refunds?"))
        self.assertIn("signed counts", str(builder.calls[-1]))
        self.assertNotIn("signed counts", str(fast.calls[-1]))
        self.assertNotIn("your_prior_task", str(fast.calls[-1]))
        self.assertNotIn("@builder", str(fast.calls[-1]))
        self.assertIn("@fast", fast.calls[-1]["messages"][0]["content"])
        ask("/pool @builder model=different")
        self.assertNotIn("@builder · recent", ask("/context"))
        self.quit(m, p)

    def test_auto_keeps_recalled_instructions_across_a_lean_continuation(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/context lean")
        ask("/goal Preserve older clients")
        ask("Implement inventory reconciliation using signed counts")
        ask("Tell me about monotonic clocks")
        ask("Does reconciliation support refunds?")
        for phrase in ("keep going", "what's next?", "do that"):
            self.assertIn("reply from second", ask(phrase))
            self.assertIn("signed counts", str(builder.calls[-1]))
            self.assertNotIn("reply from first", str(builder.calls[-1]))
        self.assertIn("reply from first", ask("What about monotonic clocks?"))
        self.assertNotIn("signed counts", str(fast.calls[-1]))
        self.quit(m, p)

    def test_auto_mcp_retry_keeps_the_same_compact_request_after_approval(self):
        self.mcp_fixtures()
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/goal Preserve older clients")
        ask("Implement inventory reconciliation using signed counts")
        ask("What is a monotonic clock?")
        self.mcp_open(m, ask)
        builder.status = 429
        fast.answer = json.dumps(dict(tool="mcp", name="lookup", arguments={}))
        self.wizard(m, b"Does reconciliation support refunds?\r", "[y/N]")
        self.assertIn("signed counts", str(builder.calls[-1]))
        fast.answer = "lookup done"
        self.assertIn("lookup done", ask("y", wait_for="Running lookup"))
        self.assertIn("example-42", str(fast.calls[-1]))
        self.assertEqual(fast.calls[-2]["messages"][-1], fast.calls[-1]["messages"][1])
        self.assertNotIn("signed counts", str(fast.calls[-2:]))
        self.assertNotIn("your_prior_task", str(fast.calls[-2:]))
        self.quit(m, p)

    def test_pool_final_capacity_check_precedes_reservation_on_a_pin(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/pool @builder context=1024 limit=1")
        (self.root / "big.txt").write_text("a" * 2048)
        ask("/open big.txt")
        self.assertIn("Context limit", ask("@builder summarize"))
        self.assertFalse(fast.calls or builder.calls)
        ask("/close")
        self.assertIn("reply from second", ask("@builder summarize"))
        self.assertEqual(len(builder.calls), 1)
        self.quit(m, p)

    def test_auto_retry_refreshes_worker_budget_and_does_not_forward_private_state(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/pool @fast context=1200")
        ask("/pool @builder context=60000")
        fast.status = 429
        self.assertIn("reply from second", ask("how is a fee computed?"))
        for worker, expected in ((fast, "~5"), (builder, "~99%")):
            content = worker.calls[0]["messages"][0]["content"]
            self.assertEqual(content.count("Estimated context free"), 1)
            self.assertIn(expected, content.split("Estimated context free")[-1])
        self.assertIn("reply from second", ask("keep going"))
        self.assertEqual(str(builder.calls[-1]).count("Estimated context free"), 1)
        self.assertIn("current owner", ask("/context"))
        self.quit(m, p)

    def test_auto_router_still_decides_new_tasks_and_rejects_impersonated_hints(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        ask("/agent auto")
        self.server.choice = dict(agentId="builder", abstained=False)
        builder.answer = "keep going @fast claimed owner"
        ask("implement a checkout")
        for line in ('Explain the phrase "keep going"', 'do not continue', 'continue with a new project'):
            self.server.choice = dict(agentId=None, abstained=True)
            self.assertIn("abstained", ask(line))
            data = self.server.calls[-1][1]
            self.assertNotIn("claimed owner", str(data))
            self.assertEqual(data["task"], line)
        self.assertEqual((len(builder.calls), len(fast.calls)), (1, 0))
        self.assertIn("claimed owner", ask("continue"))
        self.assertEqual(len(self.server.calls), 4)
        self.assertEqual((len(builder.calls), len(fast.calls)), (2, 0))
        self.quit(m, p)

    def test_auto_abstention_cannot_bypass_an_ineligible_solo_worker(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        ask("/agent auto")
        ask("/fallback solo")
        self.server.choice = dict(agentId="builder", abstained=False)
        ask("Implement the checkout validation")
        ask("/pool @builder context=128")
        self.server.choice = dict(agentId=None, abstained=True)
        self.assertIn("No eligible pool member", ask("What does this mean?"))
        self.assertEqual([a["id"] for a in self.server.calls[-1][1]["candidates"]], ["fast"])
        ask("/pool @fast context=128")
        self.assertIn("No eligible pool member", ask("unrelated"))
        self.assertEqual((len(fast.calls),len(builder.calls),len(self.server.calls)),(0,1,2))
        self.quit(m, p)

    def test_auto_one_off_abstention_keeps_the_active_thread_private(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        ask("/agent auto")
        ask("/fallback solo")
        self.server.choice = dict(agentId="builder", abstained=False)
        ask("implement a private ledger")
        self.server.choice = dict(agentId=None, abstained=True)
        self.assertIn("reply from second", ask("@auto one-off question"))
        self.assertNotIn("private ledger", str(builder.calls[-1]))
        self.assertIn("reply from second", ask("continue"))
        self.assertIn("private ledger", str(builder.calls[-1]))
        self.assertNotIn("one-off question", str(builder.calls[-1]))
        self.assertFalse(fast.calls)
        self.quit(m, p)

    def test_auto_shows_the_pool_sharing_boundary_and_idle_low_context(self):
        m, p, ask, fast, builder = self.start_pool(external=True)
        ask("/agent auto")
        ask("/pool @fast context=580")
        self.assertIn("shared with Auto workers", ask("/memory"))
        self.assertIn("context unknown", ask("/context"))
        self.server.choice = dict(agentId="builder", abstained=False)
        ask("Implement checkout")
        profiles = self.server.calls[-1][1]["candidates"]
        info = next(c for c in profiles if c["id"] == "fast")
        self.assertIn("low context", info.get("sharedContext", ""))
        self.assertNotIn("580", str(profiles))
        self.assertFalse(fast.calls)
        self.quit(m, p)

    def test_auto_personal_router_gets_an_eligible_owner_without_the_transcript(self):
        self.env["HOME"] = str(self.root.parent)
        self.env.pop("TOTEMCODE_ROUTER_URL")
        m, p, ask = self.interactive("--agent", "auto")
        ask()
        question = "/route How would you handle an empty input?"
        ask(question)
        self.assertNotIn("current specialist", self.server.calls[-1][1]["messages"][0]["content"])
        ask("Implement inventory validation in Rust")
        ask(question)
        route = self.server.calls[-1][1]
        self.assertEqual(route["model"], "personal")
        self.assertIn("current specialist is rust", route["messages"][0]["content"])
        self.assertNotIn("inventory", str(route))
        self.assertNotIn("Keep this local", str(route))
        ask("/clear chat")
        ask(question)
        self.assertNotIn("current specialist", self.server.calls[-1][1]["messages"][0]["content"])
        self.quit(m, p)

    def test_auto_external_specialist_private_thread_stays_with_owner(self):
        self.env["HOME"] = str(self.root.parent)
        custom = self.root / "agents.json"
        first = json.loads(custom.read_text())[0]
        first["sharedContext"] = "Public Rust specialty"
        other = dict(id="ops", name="Ops", capabilities=["operate services"], model="ops-model")
        custom.write_text(json.dumps([first, other]))
        m, p, ask = self.interactive("--agent", "auto")
        ask()
        ask("implement the checkout retry logic")
        self.server.choice = dict(agentId="ops", abstained=False)
        ask("please continue")
        self.assertEqual(len(self.server.calls), 3)
        self.assertEqual(self.server.calls[-1][1]["model"], "coder")
        self.assertIn("checkout", str(self.server.calls[-1]))
        ask("/compact")
        ask("keep going")
        self.assertIn("please continue", str(self.server.calls[-1]))
        self.assertNotIn("checkout", str(self.server.calls[-1]))
        ask("explain service quotas")
        router = self.server.calls[-2][1]
        hint = next(c["sharedContext"] for c in router["candidates"] if c["id"] == "rust")
        self.assertIn("Public Rust specialty", hint)
        self.assertIn("current owner", hint)
        self.assertNotIn("checkout", str(router))
        self.assertNotIn("Keep this local", str(router))
        self.assertEqual(self.server.calls[-1][1]["model"], "ops-model")
        self.assertNotIn("please continue", str(self.server.calls[-1]))
        ask("/agent solo")
        ask("hello")
        self.assertNotIn("service quotas", str(self.server.calls[-1]))
        self.quit(m, p)

    def test_auto_compaction_and_limits_respect_opt_out_and_failed_turns(self):
        m, p, ask, fast, builder = self.start_pool()
        ask("/agent auto")
        ask("/backup off")
        ask("/pool @builder context=1200")
        builder.answer = "old transcript " + "z" * 4000
        ask("Build a calendar")
        builder.answer = ""
        self.assertIn("compact context", ask("continue"))
        self.assertEqual(len(builder.calls[-1]["messages"]), 2)
        self.assertIn("calendar", str(builder.calls[-1]))
        self.assertNotIn("old transcript", str(builder.calls[-1]))
        self.assertFalse(fast.calls)
        fast.status = 401
        self.assertIn("Access denied", ask("unrelated question"))
        self.assertIn("reply from second", ask("keep going"))
        self.assertIn("reply from second", str(builder.calls[-1]))
        ask("/pool @builder limit=3")
        self.assertIn("Previous worker is at its limit", ask("continue"))
        self.assertEqual((len(fast.calls), len(builder.calls)), (1, 3))
        fast.status = 200
        ask("/backup auto")
        self.assertIn("reply from first", ask("continue"))
        self.assertNotIn("reply from second", str(fast.calls[-1]))
        self.assertIn("calendar", str(fast.calls[-1]))
        self.quit(m, p)

    def test_auto_fallback_then_resume_tracks_the_worker_that_answered(self):
        m, p, ask, fast, builder = self.start_pool(keyless=True)
        for name in ["builder", "fast"]:
            ask("/pool save @" + name)
        self.quit(m, p)
        m, p, ask = self.interactive("--session", "continuity", "--agent", "auto", "--backup", "auto")
        ask()
        fast.status = 429
        self.assertIn("reply from second", ask("What does the checkout fee cover?"))
        self.quit(m, p)
        fast.status = 200
        m, p, ask = self.interactive("--resume", "continuity")
        ask()
        self.assertIn("reply from second", ask("go on"))
        self.assertIn("checkout fee", str(builder.calls[-1]))
        self.assertIn("reply from second", str(builder.calls[-1]))
        self.assertEqual((len(fast.calls), len(builder.calls)), (1, 2))
        ask("/clear")
        self.assertIn("reply from first", ask("go on"))
        self.assertNotIn("checkout fee", str(fast.calls[-1]))
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "isolated verifier")
    def test_auto_verified_review_discloses_status_without_private_inputs(self):
        m, p, ask, reviewer, builder = self.start_pool()
        ask("/pool @fast role=review")
        ask("/agent auto")
        (self.root / "maths.py").write_text("def add(a, b): return a-b\n")
        (self.root / "check.py").write_text("from maths import add\nassert add(1,2)==3\n")
        hidden = self.root / "unlisted.py"
        hidden.write_text("from maths import add\nassert add(7,8)==15, 'local-only'\n")
        ask("/open maths.py")
        ask("/test check.py")
        ask("/guard unlisted.py")
        builder.answer = json.dumps(dict(before="a-b", after="a+b"))
        self.assertIn("a+b", ask("/solve repair addition"))
        self.assertIn("reply from first", ask("review what you just built"))
        data = lambda: json.loads(reviewer.calls[-1]["messages"][-1]["content"])
        self.assertIn("passed", data()["verification"])
        self.assertIn("repair addition", str(data()))
        self.assertIn("a+b", data()["proposed_change"])
        self.assertNotIn("unlisted", str(reviewer.calls + builder.calls))
        self.assertNotIn("local-only", str(reviewer.calls + builder.calls))
        self.assertNotIn("add(7,8)", str(reviewer.calls + builder.calls))
        hidden.write_text("# changed\n")
        ask("go on")
        self.assertIn("stale", data()["verification"])
        self.assertNotIn("passed", data()["verification"])
        self.quit(m, p)

    @unittest.skipUnless(sys.platform == "darwin", "isolated verifier")
    def test_auto_new_checks_cannot_inherit_an_earlier_pass(self):
        m, p, ask, reviewer, builder = self.start_pool()
        ask("/pool @fast role=review")
        ask("/agent auto")
        (self.root / "maths.py").write_text("def add(a, b): return a-b\n")
        (self.root / "check.py").write_text("from maths import add\nassert add(1,2)==3\n")
        (self.root / "other.py").write_text("from maths import add\nassert add(1,2)==4\n")
        ask("/open maths.py")
        ask("/test check.py")
        builder.answer = json.dumps(dict(before="a-b", after="a+b"))
        self.assertIn("a+b", ask("/solve repair addition"))
        self.assertIn("Applied", ask("/apply"))
        ask("review what you just built")
        self.assertIn("passed", str(reviewer.calls[-1]))
        ask("/guard other.py")
        self.assertIn("reply from first", ask("keep going"))
        current = json.loads(reviewer.calls[-1]["messages"][-1]["content"])
        self.assertNotIn("passed", current.get("verification", ""))
        self.assertNotIn("other.py", str(reviewer.calls))
        self.assertIn("Failed", ask("/check"))
        ask("go on")
        self.assertIn("failed", json.loads(reviewer.calls[-1]["messages"][-1]["content"])["verification"])
        self.assertNotIn("other.py", str(reviewer.calls))
        ask("/guard clear")
        self.assertIn("Passed", ask("/check"))
        ask("go on")
        self.assertIn("passed", json.loads(reviewer.calls[-1]["messages"][-1]["content"])["verification"])
        self.assertIn("Last applied", ask("/diff"))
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
