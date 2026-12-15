"""Exercise model selection and project memory through the real terminal."""
import json
import os
import signal
import subprocess


class Preferences:
    def test_no_implicit_server_model_or_qwen(self):
        for key in ("TOTEMCODE_MODEL", "TOTEMCODE_AGENTS"):
            self.env.pop(key)
        self.env.update(HOME=str(self.root.parent), PATH=str(self.root.parent))
        self.server.catalog = [{"id": "qwen-local"}]
        for color in (False, True):
            if color:
                self.env.pop("NO_COLOR")
            master, proc, ask = self.interactive(columns=82)
            self.assertIn("No active model", ask())
            self.assertNotIn("qwen", ask("/model"))
            self.assertIn("no model selected", ask("/status"))
            self.assertFalse(self.server.calls)
            self.quit(master, proc)
        m, p, ask = self.interactive(columns=82)
        ask()
        self.enter_endpoint(m)
        output = self.wizard(m, b"test-only-connection\r", "Model number")
        self.assertIn(b"qwen-local", output)
        os.write(m, b"\r")
        self.assertIn("cancelled", ask(wait_for="cancelled"))
        self.assertIn("no model selected", ask("/status"))
        self.assertEqual(len(self.server.calls), 1)
        self.quit(m, p)

    def test_native_picker_only_shows_safe_visible_models(self):
        bins = self.mock_native_pair()
        self.env.pop("NO_COLOR")
        cache = self.root.parent / ".codex"
        cache.mkdir()
        ids = ["gpt-test-a", "gpt-test-b", "--flag", "evil\n/quit", "gpt-test-a"]
        (cache / "models_cache.json").write_text(json.dumps(dict(models=[
            *[dict(visibility="list", slug=v) for v in ids],
            dict(visibility="hide", slug="hidden-version") ])))
        m, p, ask = self.interactive(columns=99)
        ask()
        self.assertIn("Codex CLI", ask("/model"))
        view = ask("1")
        self.assertIn("gpt-test-b", view)
        for key in ["hidden-version", "--flag", "evil"]:
            self.assertNotIn(key, view)
        ask("3")
        self.assertIn("codex:gpt-test-b", ask("/status"))
        self.assertFalse((bins / "requests").exists())
        self.assertFalse(self.server.calls)
        ask("hi")
        self.assertIn("codex gpt-test-b", (bins / "models").read_text())
        self.assertIn("valid", ask("/model codex --bad"))
        self.assertIn("codex:gpt-test-b", ask("/status"))
        self.quit(m, p)

    def test_specific_models_follow_mentions_swarm_defaults_and_auto_backup(self):
        bins = self.mock_native_pair()
        m, p, ask = self.interactive()
        ask()
        ask("/model claude opus")
        ask("/model codex gpt-fixture")
        self.assertIn("cli:claude:opus", ask("/backup"))
        ask("/default")
        self.quit(m, p)
        m, p, ask = self.interactive()
        self.assertIn("codex:gpt-fixture", ask())
        self.assertIn("saved default", ask("/status"))
        ask("@claude what changed")
        ask("@codex what changed")
        self.assertEqual((bins / "models").read_text().splitlines(),
                         ["claude opus", "codex gpt-fixture"])
        ask("use codex and claude in parallel to review this")
        self.assertCountEqual((bins / "models").read_text().splitlines()[2:],
                              ["claude opus", "codex gpt-fixture"])
        (bins / "codex.mode").write_text("quota")
        self.assertIn("claude answered", ask("finish the implementation"))
        self.assertEqual((bins / "models").read_text().splitlines()[-2:],
                         ["codex gpt-fixture", "claude opus"])
        self.assertFalse(self.server.calls)
        self.quit(m, p)

    def test_project_memory_restarts_forget_compact_and_isolation(self):
        self.env["HOME"] = str(self.root.parent)
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        m, p, ask = self.interactive()
        ask()
        ask("/goal Ship the editor")
        ask("Always preserve byte offsets")
        ask("remember that IDs start at one")
        ask("random conversation text")
        self.assertEqual(len(self.server.calls), 2)
        folder = self.root.parent / ".totemcode" / "memory"
        path, = folder.glob("*.json")
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertNotIn("random conversation", path.read_text())
        old = path.stat().st_mtime_ns
        for i in range(16):
            ask(f"status update {i}")
        self.assertEqual(old, path.stat().st_mtime_ns)
        p.kill()
        p.wait()
        project = self.root
        self.root = project / "lib"
        self.root.mkdir()
        m, p, ask = self.interactive("--context", "lean")
        self.assertIn("Project memory restored", ask())
        ask("/compact")
        ask("continue")
        payload = str(self.server.calls[-1])
        for text in ["Ship the editor", "preserve byte offsets", "IDs start at one"]:
            self.assertIn(text, payload)
        self.assertNotIn("random conversation", payload)
        ask("/replace 2 IDs start at zero")
        ask("/forget 1")
        self.quit(m, p)
        self.root = project
        m, p, ask = self.interactive()
        ask()
        ask("go on")
        data = str(self.server.calls[-1])
        self.assertIn("IDs start at zero", data)
        self.assertNotIn("byte offsets", data)
        self.assertNotIn("IDs start at one", data)
        self.quit(m, p)
        m, p, ask = self.interactive("--model", "unrelated")
        ask()
        self.assertNotIn("IDs start", ask("/memory"))
        self.quit(m, p)
        self.root = project.parent / "another"
        self.root.mkdir()
        m, p, ask = self.interactive()
        ask()
        self.assertNotIn("Ship the editor", ask("/memory"))
        self.quit(m, p)

    def test_project_memory_clear_off_secret_filter_and_concurrent_tabs(self):
        self.env["HOME"] = str(self.root.parent)
        m, p, ask = self.interactive()
        ask()
        n, q, other = self.interactive()
        other()
        ask("/remember Use crates only")
        self.assertIn("Another session changed", other("/decision stale"))
        other("/memory reload")
        self.assertIn("Use crates only", other("/memory"))
        self.quit(n, q)
        ask("/decision My password is private-value")
        path, = (self.root.parent / ".totemcode" / "memory").glob("*.json")
        self.assertNotIn("private-value", path.read_text())
        ask("/memory clear")
        self.assertNotIn("Use crates only", path.read_text())
        ask("/memory off")
        ask("/decision do not store this")
        self.quit(m, p)
        m, p, ask = self.interactive()
        ask()
        output = ask("/memory")
        self.assertIn("memory off", output)
        self.assertNotIn("do not store", output)
        ask("/memory on")
        ask("/remember now enabled")
        self.assertIn("now enabled", path.read_text())
        self.quit(m, p)

    def test_implicit_build_goal_restart_directive_stress_and_off(self):
        bins = self.mock_native_pair()
        m, p, ask = self.interactive()
        ask()
        ask("Build a CLI for exporting events")
        ask("We decided to store times in UTC")
        for i in range(16):
            ask(f"/decision Preserve rule {i}")
        self.assertIn("Review /memory", ask("/remember not enough space"))
        self.quit(m, p)
        m, p, ask = self.interactive("--model", "codex:test-model")
        self.assertIn("Project memory restored", ask())
        ask("continue")
        turn = json.loads((bins / "requests").read_text().splitlines()[-1])[1]
        self.assertIn("exporting events", str(turn))
        self.assertIn("times in UTC", str(turn))
        self.assertNotIn("not enough space", str(turn))
        ask("/model claude opus")
        self.assertNotIn("exporting events", ask("/memory"))
        ask("/model codex default")
        self.assertIn("times in UTC", ask("/memory"))
        ask("/memory off")
        ask("/remember dormant")
        ask("/memory on")
        ask("/remember visible")
        self.quit(m, p)
        m, p, ask = self.interactive()
        ask()
        notes = ask("/memory")
        self.assertIn("visible", notes)
        self.assertNotIn("dormant", notes)
        self.assertNotIn("times in UTC", notes)
        self.quit(m, p)

    def test_private_memory_bad_data_and_unsafe_catalog_are_ignored(self):
        bins = self.mock_native_pair()
        cache = self.root.parent / ".codex"
        cache.mkdir()
        fake = self.root / "untrusted.json"
        fake.write_text('{"models":[{"slug":"fake-model","visibility":"list"}]}')
        (cache / "models_cache.json").symlink_to(fake)
        m, p, ask = self.interactive()
        ask()
        self.assertNotIn("fake-model", ask("/model"))
        ask("/goal My editor")
        self.quit(m, p)
        path, = (self.root.parent / ".totemcode" / "memory").glob("*.json")
        path.write_text("broken data")
        m, p, ask = self.interactive()
        self.assertIn("Project memory unavailable", ask())
        ask("/decision should not overwrite data")
        self.assertEqual(path.read_text(), "broken data")
        self.assertFalse((bins / "requests").exists())
        self.quit(m, p)

    def test_model_picker_exact_id_and_custom_credential_free(self):
        bins = self.mock_native_pair()
        self.env.pop("NO_COLOR")
        m, p, ask = self.interactive(columns=68)
        ask()
        self.assertIn("Enter exact model ID", ask("/model codex"))
        self.wizard(m, b"2\r", "/model codex ")
        ask("gpt-local")
        self.assertIn("codex:gpt-local", ask("/status"))
        ask("/model claude:my-exact-id")
        self.assertIn("cli:claude:my-exact-id", ask("/status"))
        self.assertFalse((bins / "requests").exists())
        self.assertFalse(self.server.calls)
        ask("hello")
        self.assertEqual((bins / "models").read_text().splitlines(), ["claude my-exact-id"])
        self.quit(m, p)

    def test_greeting_before_build_and_distinct_project_goals(self):
        self.env["HOME"] = str(self.root.parent)
        m, p, ask = self.interactive()
        ask()
        ask("hi")
        ask("what can we build?")
        ask("Please build an inventory editor")
        ask("fix a small typo")
        self.quit(m, p)
        m, p, ask = self.interactive()
        ask()
        notes = ask("/memory")
        self.assertIn("Please build an inventory editor", notes)
        self.assertNotIn("small typo", notes)
        ask("/goal Ship version two")
        ask("Create a different tool")
        self.quit(m, p)
        m, p, ask = self.interactive()
        ask()
        self.assertIn("Ship version two", ask("/memory"))
        self.quit(m, p)

    def test_session_reset_cannot_erase_project_notes_on_next_message(self):
        self.env["HOME"] = str(self.root.parent)
        for reset in ("/clear", "/close"):
            m, p, ask = self.interactive()
            ask()
            ask("/remember Use stable IDs")
            path, = (self.root.parent / ".totemcode" / "memory").glob("*.json")
            saved = path.stat().st_mtime_ns
            ask("/remember Use stable IDs")
            self.assertEqual(path.stat().st_mtime_ns, saved)
            ask(reset)
            ask("hey")
            ask("Always keep a separate scratchpad")
            self.assertNotIn("stable IDs", str(self.server.calls[-1]))
            self.assertEqual(path.stat().st_mtime_ns, saved)
            ask("/memory reload")
            notes = ask("/memory")
            self.assertEqual(notes.count("Use stable IDs"), 1)
            self.assertNotIn("scratchpad", notes)
            ask(reset)
            ask("/memory clear")
            self.assertNotIn("stable IDs", path.read_text())
            self.quit(m, p)

    def event_worker(self):
        bins = self.mock_native_pair()
        codex = bins / "codex"
        codex.write_text(codex.read_text().splitlines()[0] + "\n" + r"""
import json, os, sys, time
from pathlib import Path
root = Path(__file__).parent
turns = json.loads(sys.stdin.read().split("\n", 1)[1])
task = json.loads(turns[-1]["content"])["task"]
with (root / "events").open("a") as log:
    print(json.dumps([sys.argv[1:], turns]), file=log)
if "--json" not in sys.argv:
    print("plain output")
    sys.exit()
def emit(kind, **kw):
    print(json.dumps(dict(type=kind, **kw)), flush=True)
if task == "slow":
    time.sleep(.22)  # Cross the first progress tick with motion off.
emit("thread.started", thread_id="private-thread")
emit("turn.started")
emit("item.completed", item=dict(type="reasoning", text="private reasoning"))
emit("item.completed", item=dict(type="command_execution", aggregated_output="private output"))
if task in ("quota", "partial", "auth"):
    if task == "partial":
        emit("item.completed", item=dict(type="agent_message", text="partial reply"))
    error = "usage_limit_reached" if task != "auth" else "401 authentication error, usage_limit_reached"
    emit("turn.failed", error=dict(message=error + " private diagnostic"))
    sys.exit(1)
if task == "slow":
    time.sleep(.15)
emit("item.completed", item=dict(type="agent_message", phase="commentary", text="private progress"))
emit("item.completed", item=dict(type="agent_message", text="response from model"))
if task == "interrupted":
    sys.exit()
if task == "malformed":
    print("private garbage")
    sys.exit()
if task == "slow":
    (root / "pending").write_text(str(os.getpid()))
emit("turn.completed", usage=dict(input_tokens=123))
if task == "slow":
    for _ in range(600):
        if (root / "release").exists(): break
        time.sleep(.01)
    (root / "pending").unlink()
""")
        return bins

    def test_codex_turn_completion_releases_prompt_before_process_exit(self):
        bins = self.event_worker()
        self.env.pop("NO_COLOR")
        self.env["TOTEMCLI_MOTION"] = "off"
        m, p, ask = self.interactive(columns=104)
        ask()
        reply = ask("slow")
        self.assertIn("Waiting for reply", reply)
        self.assertEqual(reply.count("response from model"), 1)
        self.assertNotIn("private", reply)
        self.assertNotIn("item.completed", reply)
        self.assertTrue((bins / "pending").exists())
        ask("continue")
        (bins / "release").touch()
        records = (bins / "events").read_text().splitlines()
        self.assertEqual(len(records), 2)
        history = json.loads(records[1])[1]
        self.assertEqual(history[-2]["content"], "response from model")
        self.assertNotIn("private", str(history))
        self.quit(m, p)
        self.assertFalse((bins / "pending").exists())

    def test_completed_native_worker_is_reaped_on_terminal_shutdown(self):
        bins = self.event_worker()
        for sig in (signal.SIGHUP, signal.SIGTERM):
            _, proc, ask = self.interactive("--model", "codex", columns=106)
            ask()
            self.assertIn("response from model", ask("slow"))
            pending = bins / "pending"
            pid = int(pending.read_text())
            os.kill(pid, 0)
            proc.send_signal(sig)
            self.assertEqual(proc.wait(timeout=3), 1)
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)
            pending.unlink(missing_ok=True)

    def test_codex_chat_events_fail_closed_and_only_retry_fresh_quota(self):
        bins = self.event_worker()
        m, p, ask = self.interactive()
        ask()
        for task in ("interrupted", "malformed", "partial", "auth"):
            out = ask(task)
            self.assertNotIn("private", out)
            self.assertNotIn("response from model", out)
            self.assertNotIn("claude answered", out)
            self.assertFalse((bins / "requests").exists())
        self.assertIn("claude answered", ask("quota"))
        self.assertEqual(len((bins / "requests").read_text().splitlines()), 1)
        self.quit(m, p)

    def test_codex_short_greeting_is_real_pinned_and_context_free_only(self):
        bins = self.event_worker()
        m, p, ask = self.interactive("--model", "codex:exact-model")
        ask()
        self.assertIn("response from model", ask("Hi!"))
        ask("hi")
        ask("/clear")
        ask("hi, can you fix a bug?")
        ask("/clear")
        ask("/open add.rs")
        ask("hi")
        ask("/close")
        ask("/remember Retain this requirement")
        ask("hello")
        self.quit(m, p)
        records = [json.loads(x) for x in (bins / "events").read_text().splitlines()]
        self.assertEqual(len(records), 5)
        for i, (flags, turns) in enumerate(records):
            self.assertIn("--ignore-user-config", flags)
            self.assertIn("--ephemeral", flags)
            self.assertIn("--json", flags)
            self.assertEqual(flags[flags.index("--model")+1], "exact-model")
            self.assertEqual(flags[flags.index("--sandbox")+1], "read-only")
            self.assertEqual(any(k.startswith("model_instructions_file=") for k in flags), i == 0)
        self.assertIn("Retain this requirement", str(records[-1][1]))
        self.assertEqual(self.run_cli("--model", "codex", "hi").strip(), "plain output")
