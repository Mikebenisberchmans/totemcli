"""Personal MCP fixtures. No user settings, real providers or external servers."""

import json
import os
import sys
import signal
import termios


TOOL = {
    "name": "lookup",
    "description": "Find an example",
    "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
}


def mcp_http(handler, body):
    method = body["method"]
    headers = handler.headers
    handler.server.metadata.append((
        headers.get("Authorization") == "Bearer local-fixture",
        headers.get("Mcp-Session-Id"),
        headers.get("MCP-Protocol-Version"),
    ))
    if handler.path == "/mcp/redirect":
        handler.send_response(307)
        handler.send_header("Location", "/mcp/copied")
        handler.end_headers()
        return
    if handler.path == "/mcp/denied":
        handler.send_response(401)
        handler.end_headers()
        handler.wfile.write(b"secret-diagnostic")
        return
    if method == "notifications/initialized":
        handler.send_response(202)
        handler.end_headers()
        return
    msg = dict(jsonrpc="2.0", id=body["id"])
    if method == "initialize":
        msg["result"] = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}
        handler.send_response(200)
        handler.send_header("Content-Type", "application/json")
        handler.send_header("Mcp-Session-Id", "session-1")
        handler.end_headers()
        handler.wfile.write(json.dumps(msg).encode())
    elif method == "tools/list":
        msg["result"] = {"tools": [TOOL]}
        handler.reply(json.dumps(msg))
    elif method == "tools/call":
        msg["result"] = {"structuredContent": {"found": 42}}
        if handler.path == "/mcp/wrong":
            msg["id"] += 1
        handler.reply(
            ': starting\r\n\r\ndata: {"jsonrpc":"2.0","method":"notifications/progress"}\r\n\r\n'
            + "event: message\r\ndata: " + json.dumps(msg) + "\r\n\r\n",
            "text/event-stream",
        )


FIXTURE = r"""
import json,os,sys
from pathlib import Path
assert "TOTEMCODE_API_KEY" not in os.environ
assert "TOTEMCLI_API_KEY" not in os.environ
log = Path(__file__).with_suffix(".events")
tool = json.loads(sys.argv[1])
def send(data):
    print(json.dumps(dict(jsonrpc="2.0",**data)),flush=True)
for line in sys.stdin:
    body=json.loads(line)
    with log.open("a") as f: print(line.strip(),file=f)
    if "method" not in body:
        assert body["id"] == "ping" and body["result"] == {}
        continue
    method=body["method"]
    if method=="notifications/initialized":
        continue
    if method=="initialize":
        assert body["params"]["clientInfo"]["name"]=="totemcli"
        result={"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}
    elif method=="tools/list":
        if body["params"].get("cursor")=="next":
            result={"tools":[tool]}
        else:
            send({"method":"ping","id":"ping"})
            result={"tools":[dict(tool,name="hidden_tool")],"nextCursor":"next"}
    elif method=="tools/call":
        assert body["params"]["name"]=="lookup"
        q=body["params"]["arguments"].get("q","")
        if q=="wait":
            import time
            time.sleep(10)
        result={"content":[{"type":"text","text":"example-42\x1b[31m"}],"isError":q=="error"}
    else:
        raise ValueError()
    send(dict(id=body["id"],result=result))
"""


class McpTests:
    def mcp_fixtures(self):
        home = self.root.parent
        self.env.update(HOME=str(home), TEST_BEARER="local-fixture")
        self.server.metadata = []
        folder = home / ".codex"
        folder.mkdir()
        path = home / "fixture.py"
        path.write_text(FIXTURE)
        args = json.dumps([str(path), json.dumps(TOOL)])
        (folder / "config.toml").write_text(
            f'[mcp_servers.local]\ncommand = {json.dumps(sys.executable)}\nargs = {args}\n'
            'disabled_tools = ["hidden_tool"]\n'
            '[mcp_servers.skipped]\nenabled = false\ncommand = "skip"\n'
            f'[mcp_servers.shared]\nurl = "{self.env["TOTEMCODE_ROUTER_URL"]}/mcp"\n'
            'bearer_token_env_var = "TEST_BEARER"\n'
        )
        remote = dict(type="http", headers={"Authorization": "Bearer local-fixture"})
        servers = {
            name: dict(remote, url=self.env["TOTEMCODE_ROUTER_URL"] + "/mcp" + suffix)
            for name, suffix in [("shared", ""), ("denied", "/denied"), ("wrong", "/wrong"), ("redir", "/redirect")]
        }
        settings = {
            "mcpServers": servers,
            "projects": {str(self.root.resolve()): {"mcpServers": {"personal": servers["shared"]}}},
        }
        (home / ".claude.json").write_text(json.dumps(settings))
        (self.root / ".mcp.json").write_text('{"mcpServers":{"untrusted_project":{"command":"skip"}}}')
        return path.with_suffix(".events")

    def mcp_open(self, master, prompt, name="local"):
        notice = self.wizard(master, f"/mcp {name}\r".encode(), "[y/N]")
        self.assertNotIn(b"local-fixture", notice)
        result = prompt("y", wait_for="Connected")
        self.assertIn("lookup", result)
        self.assertNotIn("local-fixture", result)
        return result

    def test_slash_palette_first_key_scroll_filter_and_tab(self):
        self.env.pop("NO_COLOR")
        for columns in (99, 160):
            master, proc, prompt = self.interactive(columns=columns)
            prompt()
            first = self.wizard(master, b"/", "Enter select")
            for cmd in (b"/mcp", b"/summon", b"/tools", b"/connect", b"/model"):
                self.assertIn(cmd, first)
            self.wizard(master, b"\x1b[A", "\x1b[7m /quit ")
            self.wizard(master, b"\x1b[B", "\x1b[7m /help ")
            self.wizard(master, b"\x1b[B", "\x1b[7m /mcp ")
            self.wizard(master, b"\x1b[B", "\x1b[7m /connect ")
            self.wizard(master, b"\t", "1/1")
            os.write(master, b"\r")
            menu = prompt(wait_for="Connect an API")
            self.assertIn("OpenRouter", menu)
            prompt("6")
            self.wizard(master, b"/", "\x1b[7m /help ")
            self.wizard(master, b"sum", "1/1")
            self.wizard(master, b"\r", "❯ /summon ")
            self.assertFalse(self.server.calls)
            self.quit(master, proc, b"\x03\x03")

    def test_slash_menu_opens_mcp_without_starting_servers(self):
        log = self.mcp_fixtures()
        self.env.pop("NO_COLOR")
        master, proc, prompt = self.interactive(columns=99)
        prompt()
        self.wizard(master, b"/", "Enter select")
        self.wizard(master, b"\x1b[B", "\x1b[7m /mcp ")
        os.write(master, b"\r")
        menu = prompt(wait_for="MCP servers")
        for text in ["codex:local", "claude:shared", "claude:personal"]:
            self.assertIn(text, menu)
        for text in ["skipped", "untrusted_project", "local-fixture", "fixture.py"]:
            self.assertNotIn(text, menu)
        self.wizard(master, b"\r", "and list tools?")
        prompt("n", wait_for="What should we build?")
        self.assertFalse(log.exists())
        self.assertFalse(self.server.calls)
        self.quit(master, proc)

    def test_mcp_local_confirm_and_filter_without_model(self):
        log = self.mcp_fixtures()
        self.env["TOTEMCODE_API_KEY"] = "local-fixture"
        master, proc, prompt = self.interactive("--session", "local")
        prompt()
        first = self.wizard(master, b"/", "Tab fill")
        self.assertIn(b"/mcp", first)
        self.assertNotIn(b"\x1b[7m", first)
        self.assertIn("claude:shared", prompt("mcp"))
        self.assertIn("Both clients", prompt("/mcp shared"))
        self.assertFalse(log.exists())
        self.assertNotIn("hidden_tool", self.mcp_open(master, prompt))
        self.assertIn("properties", prompt("/tools lookup"))
        self.assertIn("Unknown or disabled", prompt("/mcp call hidden_tool"))
        self.assertIn("JSON object", prompt("/mcp call lookup []"))
        self.wizard(master, b'/mcp call lookup {"q":"red"}\r', "Show result locally")
        prompt("n", wait_for="Skipped")
        self.assertNotIn("tools/call", log.read_text())
        for query, expected in [("green", "example-42"), ("error", "Tool failed")]:
            self.wizard(master, f'/mcp call lookup {{"q":"{query}"}}\r'.encode(), "[y/N]")
            result = prompt("y", wait_for=expected)
            self.assertIn(expected, result)
            self.assertNotIn("\x1b[31m", result)
        calls = [json.loads(s) for s in log.read_text().splitlines() if "tools/call" in s]
        self.assertEqual([c["params"]["arguments"]["q"] for c in calls], ["green", "error"])
        self.assertIn("MCP disconnected", prompt("/mcp off"))
        self.assertIn("Connect an MCP server first", prompt("/tools"))
        self.assertFalse(self.server.calls)
        self.quit(master, proc)
        record = (self.root.parent / ".totemcode/local.json").read_text()
        for item in ["example-42", "lookup", "fixture", "green"]:
            self.assertNotIn(item, record)

    def test_mcp_cli_tool_request_keeps_credentials_and_result_local_to_one_turn(self):
        log = self.mcp_fixtures()
        bins = self.mock_native_pair()
        for model in ["codex", "claude"]:
            target = "cli:claude" if model == "claude" else model
            master, proc, prompt = self.interactive("--model", target, "--session", model)
            prompt()
            self.mcp_open(master, prompt)
            shown = self.wizard(master, b"look up the fixture\r", "[y/N]")
            self.assertIn(b"Send result to " + target.encode(), shown)
            self.assertIn(b'{"q":"blue"}', shown)
            self.assertNotIn(b'"tool":', shown)
            self.assertIn(model + " answered", prompt("y", wait_for="answered"))
            self.assertIn("disconnected", prompt("/mcp off"))
            self.assertIn("answered", prompt("ordinary question"))
            self.quit(master, proc)
            record = (self.root.parent / f".totemcode/{model}.json").read_text()
            self.assertNotIn("example-42", record)
            turns = [json.loads(s)[1] for s in (bins / "requests").read_text().splitlines() if json.loads(s)[0] == model]
            self.assertEqual(len(turns), 3)
            self.assertIn("lookup", turns[0][0]["content"])
            self.assertIn("example-42", turns[1][-1]["content"])
            self.assertNotIn("example-42", str(turns[2]))
            self.assertNotIn("hidden_tool", str(turns))
        self.assertEqual(log.read_text().count("tools/call"), 2)
        self.assertFalse(self.server.calls)

    def test_mcp_http_credentials_sse_and_protocol(self):
        self.mcp_fixtures()
        master, proc, prompt = self.interactive()
        prompt()
        for name in ["claude:shared", "codex:shared"]:
            self.mcp_open(master, prompt, name)
            self.wizard(master, b"/mcp call lookup\r", "[y/N]")
            self.assertIn('{"found":42}', prompt("yes", wait_for="found"))
            prompt("/mcp off")
        self.assertEqual(self.server.metadata, ([(True, None, None)] + [(True, "session-1", "2025-06-18")] * 3) * 2)
        self.assertTrue(all(p == "/mcp" for p, _ in self.server.calls))
        self.quit(master, proc)

    def test_mcp_http_no_redirection_no_retry(self):
        self.mcp_fixtures()
        master, proc, prompt = self.interactive()
        prompt()
        for name, reason in [("denied", "authorization required"), ("redir", "HTTP 307")]:
            self.wizard(master, f"/mcp {name}\r".encode(), "[y/N]")
            output = prompt("y", wait_for=reason)
            self.assertIn(reason, output)
            self.assertNotIn("secret-diagnostic", output)
        self.mcp_open(master, prompt, "wrong")
        self.wizard(master, b"/mcp call lookup\r", "[y/N]")
        self.assertIn("Unexpected MCP response", prompt("y", wait_for="Unexpected MCP response"))
        self.assertIn("Reconnect", prompt("/mcp call lookup"))
        self.assertEqual(sum(b["method"] == "tools/call" for _, b in self.server.calls), 1)
        self.assertNotIn("/mcp/copied", [p for p, _ in self.server.calls])
        self.quit(master, proc)

    def test_mcp_shutdown_during_nested_prompts(self):
        log = self.mcp_fixtures()
        script = log.with_suffix(".py")
        # Stay alive briefly after EOF so a closed pipe cannot mask a leaked server.
        script.write_text(
            "import os, pathlib\n"
            "pathlib.Path(__file__).with_suffix('.pid').write_text(str(os.getpid()))\n"
            + script.read_text() + "\nimport time\ntime.sleep(4)\n"
        )
        for field, sig in [("tool", signal.SIGHUP), ("url", signal.SIGTERM), ("key", signal.SIGHUP)]:
            with self.subTest(field=field):
                master, proc, prompt = self.interactive()
                prompt()
                self.mcp_open(master, prompt)
                pid = int(log.with_suffix(".pid").read_text())
                if field == "tool":
                    self.wizard(master, b"/mcp call lookup\r", "[y/N]")
                elif field == "url":
                    self.wizard(master, b"/connect custom\r", "API root including")
                else:
                    self.enter_endpoint(master)
                    os.write(master, b"test-only-connection")
                os.kill(pid, 0)
                proc.send_signal(sig)
                self.assertEqual(proc.wait(timeout=3), 1)
                with self.assertRaises(ProcessLookupError):
                    os.kill(pid, 0)
                flags = termios.tcgetattr(master)[3]
                self.assertTrue(flags & termios.ECHO and flags & termios.ICANON)
        self.assertNotIn('"tools/call"', log.read_text())
        self.assertFalse(self.server.calls)

    def test_mcp_interrupt_cannot_replay_a_tool(self):
        log = self.mcp_fixtures()
        master, proc, prompt = self.interactive()
        prompt()
        for _ in range(5):
            self.mcp_open(master, prompt)
            offset = len(log.read_text().splitlines())
            self.wizard(master, b'/mcp call lookup {"q":"wait"}\r', "[y/N]")
            self.wizard(master, b"y\r", "Running lookup")
            # Interrupt immediately. The signal listener must already be armed.
            proc.send_signal(signal.SIGINT)
            prompt(wait_for="Interrupted locally")
            self.assertIn("Reconnect", prompt("/mcp call lookup"))
            events = [json.loads(line) for line in log.read_text().splitlines()[offset:]]
            self.assertLessEqual(sum(e.get("method") == "tools/call" for e in events), 1)
        self.quit(master, proc)

    def test_mcp_picker_prefills_arguments_but_never_runs_on_selection(self):
        log = self.mcp_fixtures()
        self.env.pop("NO_COLOR")
        master, proc, prompt = self.interactive(columns=99)
        prompt()
        self.mcp_open(master, prompt)
        self.assertIn("Enter to see inputs", prompt("/tools"))
        draft = self.wizard(master, b"\r", "❯ /mcp call lookup ")
        self.assertIn(b"properties", draft)
        self.assertNotIn("tools/call", log.read_text())
        self.wizard(master, b'{"q":"from picker"}\r', "[y/N]")
        self.assertIn("example-42", prompt("y", wait_for="example-42"))
        self.assertIn("from picker", log.read_text())
        self.assertFalse(self.server.calls)
        self.quit(master, proc)

    def test_mcp_native_only_uses_selected_server_without_a_model_turn(self):
        self.mcp_fixtures()
        folder = self.mock_native_pair()
        (folder / "codex").write_text(
            f"#!{sys.executable}\n" + r"""
import json,sys,os
from pathlib import Path
assert sys.argv[1:3] == ["app-server","--stdio"]
assert "mcp_servers.shared.enabled=false" in sys.argv
assert "features.hooks=false" in sys.argv and "features.apps=false" in sys.argv
assert "TEST_BEARER" not in os.environ
for raw in sys.stdin:
    m=json.loads(raw)
    params=m["params"]
    method=m["method"]
    if method=="initialize":
        assert params["capabilities"]["experimentalApi"]
        result={}
    elif method=="initialized":continue
    elif method=="thread/start":
        assert params["ephemeral"] and params["sandbox"]=="read-only"
        assert Path(params["cwd"]).resolve()==Path.cwd()
        assert not (Path.cwd()/"add.rs").exists()
        result={"thread":{"id":"demo"}}
    elif method=="mcpServerStatus/list":
        assert params["threadId"]=="demo" and params["serverName"]=="local"
        tool={"name":"lookup","inputSchema":{"type":"object"}}
        result={"data":[{"name":"local","tools":{"lookup":tool}}]}
    elif method=="mcpServer/tool/call":
        assert params=={"threadId":"demo","server":"local","tool":"lookup","arguments":{"q":5}}
        result={"content":[{"type":"text","text":"signed-in-fixture"}]}
    else: raise AssertionError(method)
    print(json.dumps(dict(id=m["id"],result=result)),flush=True)
"""
        )
        self.env["TOTEMCODE_MODEL"] = "personal"
        master, proc, prompt = self.interactive()
        prompt()
        self.assertIn("Native mode needs", prompt("/mcp native claude:shared"))
        self.mcp_open(master, prompt, "native codex:local")
        self.wizard(master, b'/mcp call lookup {"q":5}\r', "[y/N]")
        prompt("yes", wait_for="signed-in-fixture")
        self.assertFalse(self.server.calls)
        self.quit(master, proc)

    def test_mcp_streamed_tool_approval_denial_and_no_followup_recursion(self):
        log = self.mcp_fixtures()
        envelope = json.dumps(dict(tool="mcp", name="lookup", arguments={"q": "test"}))
        self.server.streams = {"personal": "".join(
            "data: " + json.dumps({"choices": [{"delta": {"content": part}}]}) + "\n\n"
            for part in [envelope[:2], envelope[2:]]
        ) + "data: [DONE]\n\n"}
        master, proc, prompt = self.interactive("--backup", "spare")
        prompt()
        self.mcp_open(master, prompt)
        reply = self.wizard(master, b"look up a sample\r", "[y/N]")
        self.assertNotIn(b'"tool":', reply)
        self.assertIn(b"Send result to personal", reply)
        prompt("n", wait_for="Skipped")
        self.assertNotIn("tools/call", log.read_text())
        self.assertEqual(len(self.server.calls), 1)
        self.wizard(master, b"look up a second sample\r", "[y/N]")
        prompt("y", wait_for='"tool":')
        self.assertEqual(len(self.server.calls), 3)
        self.assertEqual(log.read_text().count("tools/call"), 1)
        self.assertIn("example-42", self.server.calls[-1][1]["messages"][-1]["content"])
        self.server.streams = {"spare": self.server.streams["personal"]}
        self.server.limits = {"personal": (429, "usage_limit_reached")}
        reply = self.wizard(master, b"look up a final sample\r", "[y/N]")
        self.assertIn(b"Send result to spare", reply)
        prompt("yes", wait_for='"tool":')
        self.assertEqual([b["model"] for _, b in self.server.calls], ["personal"] * 4 + ["spare"] * 2)
        self.assertIn("example-42", self.server.calls[-1][1]["messages"][-1]["content"])
        self.quit(master, proc)

    def test_mcp_results_never_follow_a_backup_or_carry_previous_chat(self):
        self.mcp_fixtures()
        master, proc, prompt = self.interactive("--backup", "spare")
        prompt()
        prompt("test goal")
        prompt("private transcript only")
        prompt("latest request")
        self.mcp_open(master, prompt)
        self.server.candidates = {"personal": (0, dict(tool="mcp", name="lookup", arguments={}))}
        self.wizard(master, b"look up the example\r", "[y/N]")
        self.server.limits = {"personal": (429, "usage_limit_reached")}
        prompt("y", wait_for="Running lookup")
        self.assertEqual([b["model"] for _, b in self.server.calls], ["personal"] * 5)
        self.assertIn("example-42", str(self.server.calls[-1]))
        self.server.candidates = {"spare": (0, dict(tool="mcp", name="lookup", arguments={}))}
        self.wizard(master, b"look up another example\r", "[y/N]")
        prompt("y", wait_for='"tool":')
        for _, body in self.server.calls[-2:]:
            self.assertEqual(body["model"], "spare")
            self.assertNotIn("private transcript only", str(body))
            self.assertIn("test goal", str(body))
            self.assertIn("latest request", str(body))
        self.quit(master, proc)

    def test_mcp_bad_settings_do_not_expose_parser_input_or_launch_project_code(self):
        self.mcp_fixtures()
        home = self.root.parent
        path = home / ".codex/config.toml"
        path.write_text('this is not TOML "private-parse-text"')
        (home / ".claude.json").write_text('"not a config"')
        master, proc, prompt = self.interactive()
        prompt()
        output = prompt("/mcp")
        self.assertIn("Could not read personal codex", output)
        self.assertIn("No personal MCP servers", output)
        self.assertNotIn("private-parse-text", output)
        self.assertNotIn("untrusted_project", output)
        path.write_text('[mcp_servers.hidden]\ncommand="skip"')
        path.chmod(0o666)
        self.assertIn("No personal MCP servers", prompt("/mcp list"))
        self.assertFalse(self.server.calls)
        self.quit(master, proc)
