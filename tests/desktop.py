"""Opt-in macOS smoke test. Only our disposable app is targeted for UI actions."""

import json, time, tempfile, subprocess, base64, sys, signal, os, select
from terminal import Terminal, CLI
from pathlib import Path

cli = CLI
capabilities = json.loads(subprocess.check_output([cli, "--computer", "doctor"]))
if not capabilities["accessibility"]:
    raise SystemExit(
        "Run this opt-in test in a macOS terminal with Accessibility enabled."
    )
with tempfile.TemporaryDirectory() as d:
    p = Path(d)
    app = p / "TotemFixture"
    (p / "main.swift").write_text(
        """
import Cocoa
let application = NSApplication.shared
application.setActivationPolicy(.accessory)
let window = NSWindow(contentRect:NSRect(x:30,y:30,width:304,height:210),styleMask:[.titled,.closable],backing:.buffered,defer:false)
window.title="Totem fixture"
let text = NSTextField(frame:NSRect(x:12,y:90,width:245,height:26))
text.placeholderString = "Sample"
let secure = NSSecureTextField(frame:NSRect(x:12,y:55,width:245,height:26))
secure.stringValue="not-for-snapshot"
let search = NSSearchField(frame:NSRect(x:12,y:135,width:245,height:26))
search.placeholderString = "Find"
class Handle: NSObject {
    @objc func tap(_ sender:Any?) {
        try? (text.stringValue+search.stringValue).write(toFile:"tap",atomically:true,encoding:.utf8)
        search.stringValue = ""
    }
}
let handler=Handle()
let button=NSButton(title:"Test submit",target:handler,action:#selector(Handle.tap(_:)))
button.frame=NSRect(x:12,y:12,width:133,height:32)
window.contentView!.addSubview(text)
window.contentView!.addSubview(secure)
window.contentView!.addSubview(button)
window.contentView!.addSubview(search)
window.orderBack(nil)
Timer.scheduledTimer(withTimeInterval:0.05,repeats:true){_ in
    if FileManager.default.fileExists(atPath:"rename") {
        try? FileManager.default.removeItem(atPath:"rename")
        window.title = "Changed while waiting"
        try? "changed".write(toFile:"changed",atomically:true,encoding:.utf8)
    }
}
Timer.scheduledTimer(withTimeInterval:75,repeats:false){_ in NSApp.terminate(nil)}
application.run()
"""
    )
    subprocess.run(["xcrun", "swiftc", "main.swift", "-o", str(app)], cwd=p, check=True)
    fixture = subprocess.Popen(
        [app], cwd=p, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    client = None
    try:
        time.sleep(1.3)
        assert fixture.poll() is None
        appid = str(fixture.pid)
        check = subprocess.run(
            [cli, "--computer", "state", appid],
            capture_output=True,
            text=True,
            timeout=6,
        )
        print("scoped state", check.returncode, check.stderr[:200])
        if check.returncode:
            raise RuntimeError("unavailable")
        assert "not-for-snapshot" not in check.stdout
        fixture_name = json.loads(check.stdout)["app"]["name"]
        print(
            [
                (v["element_index"], v["role"], v["actions"])
                for v in json.loads(check.stdout)["controls"]
            ][:14]
        )
        client = subprocess.Popen(
            [
                cli,
                "--computer",
                "mcp",
                "--app",
                appid,
                "--allow-actions",
                "--allow-images",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            cwd=p,
        )

        def rpc(method, **params):
            client.stdin.write(
                json.dumps(dict(jsonrpc="2.0", method=method, id=1, params=params))
                + "\n"
            )
            client.stdin.flush()
            return json.loads(client.stdout.readline())["result"]

        def tool(name, **args):
            return rpc("tools/call", name=name, arguments=args)

        def state():
            result = tool("get_app_state")
            assert not result.get("isError"), str(result)[:170]
            return json.loads(result["content"][0]["text"])

        rpc("initialize", protocolVersion="2025-11-25")
        assert tool("get_app_state", app="out of scope")["isError"]
        view = state()
        field = next(
            c["element_index"]
            for c in view["view"]["controls"]
            if "set" in c["actions"]
        )
        button = next(
            c["element_index"]
            for c in view["view"]["controls"]
            if c["label"] == "Test submit"
        )
        result = tool(
            "set_value",
            snapshot=view["snapshot"],
            element_index=field,
            text="test only",
        )
        assert not result.get("isError"), str(result)[:160]
        assert tool("click", snapshot=view["snapshot"], element_index=button)["isError"]
        view = state()
        result = tool("click", snapshot=view["snapshot"], element_index=button)
        assert not result.get("isError"), str(result)[:160]
        time.sleep(0.15)
        assert (p / "tap").read_text() == "test only"
        print(
            "MCP app binding, secure field exclusion, stale-control rejection, text value and button press verified"
        )
        if capabilities["screen_recording"]:
            image = tool("screenshot")["content"][0]
            assert image.get("mimeType") == "image/png", image.get("text")
            assert base64.b64decode(image["data"]).startswith(b"\x89PNG")
            print("Synthetic single window capture verified")
        else:
            print("Skipping screenshot without Screen Recording access.")
        (p / "tap").unlink()
        suite = Terminal()
        suite.setUp()
        try:
            suite.env["HOME"] = str(suite.root.parent)
            suite.server.candidates = {
                "personal": (0, dict(action="click", element_index=button))
            }
            master, proc, prompt = suite.interactive(
                "--session", "demo", "--file", "add.rs"
            )
            prompt()
            assert "Test submit" in prompt("/computer use " + appid)
            assert not suite.server.calls
            assert "/computer run" in prompt("/computer ask Click Test submit")
            assert not (p / "tap").exists()
            prompt("/computer cancel")
            assert "No pending" in prompt("/computer run")
            assert "/computer run" in prompt("/computer ask Click Test submit")
            assert "Action sent" in prompt("/computer run")
            assert "No pending" in prompt("/computer run")
            assert (p / "tap").read_text() == "test only"
            assert "not-for-snapshot" not in str(suite.server.calls)
            assert "add.rs" not in str(suite.server.calls)
            assert len(suite.server.calls) == 2
            assert "/computer run" in prompt("/computer ask Click Test submit")
            del suite.server.candidates
            suite.server.limits = {"personal": (429, "rate_limit_exceeded")}
            assert "desktop detached" in prompt("continue coding")
            assert "No pending" in prompt("/computer run")
            assert "Use /computer use APP" in prompt("/computer ask Click Test submit")
            assert len(suite.server.calls) == 5
            assert "Test submit" not in str(suite.server.calls[-2:])
            suite.quit(master, proc)
            assert (
                "Test submit"
                not in (suite.root.parent / ".totemcode/demo.json").read_text()
            )
            print(
                "Desktop suggestions required explicit approval, executed once, and stayed out of chat."
            )
            # Use the real native adapter paths, with both account executables
            # replaced by local test doubles and no live credentials on PATH.
            suite.env["PATH"] = str(p)
            for name in ("codex", "claude"):
                stub = p / name
                stub.write_text(
                    f"#!{sys.executable}\n"
                    + r"""
from pathlib import Path
import json,sys
name = Path(sys.argv[0]).name
required = "--restricted" if name == "claude" else "--ephemeral"
assert required in sys.argv
turns = json.loads(sys.stdin.read().split("\n", 1)[1])
assert len(turns) == 2
request = json.loads(turns[-1]["content"])
if "view" not in request:
    assert "computer tool" in turns[0]["content"]
    if request["task"].startswith("How do I "):
        print("Just an explanation.")
    else:
        print(json.dumps(dict(tool="computer", app="TotemFixture")))
    sys.exit(0)
assert "not-for-snapshot" not in str(turns) and "add.rs" not in str(turns)
controls = request["view"]["controls"]
button = next(c for c in controls if "Test submit" in str(c))
Path(sys.argv[0]).with_suffix(".called").touch()
if "simulate limit" in request["task"]:
    print("ERROR: usage_limit_reached", file=sys.stderr)
    sys.exit(1)
if "steps" in request:
    assert set(request) == {"task","view","steps","actions_left"}
    assert "test only" not in str(turns)
    steps = request["steps"]
    if "search for demo" in request["task"]:
        search = next(c for c in controls if c["role"] == "AXSearchField")
        if not steps:
            assert search["empty"]
            print(json.dumps(dict(action="set", element_index=search["element_index"], text="demo")))
            sys.exit(0)
        assert steps[0]["observed"] == "text matched"
        if len(steps) == 2:
            assert search["empty"] and steps[1]["observed"] == "window controls changed"
            print(json.dumps(dict(answer="Search was submitted and the field is empty.")))
            sys.exit(0)
        assert not search["empty"]
    if "inspect" in request["task"]:
        print(json.dumps(dict(answer="I see Test submit.")))
        sys.exit(0)
    if "slow worker" in request["task"]:
        import time
        Path(sys.argv[0]).with_suffix(".waiting").touch()
        time.sleep(15)
else:
    assert set(request) == {"task","view"}
print(json.dumps(dict(action="click",element_index=button["element_index"])))
"""
                )
                stub.chmod(0o700)
            for name, model in [("codex", "codex"), ("claude", "cli:claude")]:
                (p / "tap").unlink()
                master, proc, prompt = suite.interactive("--model", model, "--file", "add.rs", "--session", name)
                prompt()
                assert "Test submit" in prompt("/computer use " + appid)
                if name == "codex":
                    assert "quota" in prompt("/computer ask simulate limit")
                    assert not (p / "claude.called").exists()
                assert "/computer run" in prompt("/computer ask Click Test submit")
                assert (p / (name + ".called")).exists()
                assert not (p / "tap").exists()
                assert "Action sent" in prompt("/computer run")
                assert "No pending" in prompt("/computer run")
                assert (p / "tap").read_text() == "test only"
                (p / "tap").unlink()
                assert "What should I do" in prompt("use my computer and do it for me")
                assert "I see Test submit" in prompt("inspect controls in " + fixture_name)
                task = "Use my computer to click Test submit in " + fixture_name
                assert "Allow this one action" in prompt(task)
                assert "not performed" in prompt("n")
                assert not (p / "tap").exists()
                if name == "codex":
                    assert "visible window" in prompt("Use my computer to open " + fixture_name)
                    assert "Allow this one action" in prompt(task)
                    (p / "rename").touch()
                    for _ in range(100):
                        if (p / "changed").exists():
                            break
                        time.sleep(0.02)
                    assert (p / "changed").exists()
                    assert "window changed" in prompt("yes")
                    assert not (p / "tap").exists()
                    assert "Allow this one action" in prompt(task)
                    assert "Stopped before repeating" in prompt("y")
                    assert (p / "tap").read_text() == "test only"
                    (p / "tap").unlink()
                    os.write(master, ("use my computer to try a slow worker in " + fixture_name + "\r").encode())
                    deadline = time.monotonic() + 4
                    while not (p / "codex.waiting").exists() and time.monotonic() < deadline:
                        if select.select([master], [], [], 0.02)[0]:
                            os.read(master, 8192)
                    assert (p / "codex.waiting").exists()
                    proc.send_signal(signal.SIGINT)
                    assert "Desktop task stopped" in prompt(wait_for="Desktop task stopped")
                    assert not (p / "tap").exists()
                task = "use my computer to search for demo and click Test submit in " + fixture_name
                preview = prompt(task)
                assert "Fill search field" in preview and 'with "demo"' in preview, preview[-500:]
                assert "Text verified" in preview and "Allow this one action" in preview
                assert not (p / "tap").exists()
                assert "Search was submitted" in prompt("y")
                assert (p / "tap").read_text() == "test onlydemo"
                assert "No pending" in prompt("/computer run")
                assert "quota" in prompt("use my computer to simulate limit in " + fixture_name)
                journal = (suite.root.parent / ".totemcode" / (name + ".json")).read_text()
                assert "Test submit" not in journal and "demo" not in journal
                assert len(suite.server.calls) == 5
                suite.quit(master, proc)
                print(name, "verified plain-language inspection, refusal, automatic search, approved click and fresh result")
                (p / "tap").unlink()
                master, proc, prompt = suite.interactive("--model", model, "--session", name+"-implicit")
                prompt()
                request = "search for demo and click Test submit in " + fixture_name
                preview = prompt(request)
                assert "Text verified" in preview and "Allow this one action" in preview
                assert '"tool"' not in preview and not (p / "tap").exists()
                assert "Search was submitted" in prompt("yes")
                assert (p / "tap").read_text() == "test onlydemo"
                assert "read this window" in prompt("inspect my current task")
                assert "No window was shared" in prompt("n")
                assert "read this window" in prompt("inspect my current task")
                assert "I see Test submit" in prompt("y")
                prompt("/open add.rs")
                assert "read this window" in prompt("inspect controls in " + fixture_name)
                assert "No window was shared" in prompt("n")
                journal = (suite.root.parent / ".totemcode" / (name+"-implicit.json")).read_text()
                assert "Test submit" not in journal and "current task" not in journal
                assert "Just an explanation" in prompt("How do I inspect controls in " + fixture_name + "?")
                suite.quit(master, proc)
                print(name, "selected the computer tool from chat, asked about inferred scope and answered a how-to without acting")
        finally:
            suite.doCleanups()
    finally:
        if client:
            client.stdin.close()
            client.wait(timeout=3)
        fixture.terminate()
        fixture.wait(timeout=3)
