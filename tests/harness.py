"""Compare fresh CLI turns against the same local OpenAI-compatible stream."""

import argparse
import json
import os
from pathlib import Path
import selectors
import signal
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

ROOT = Path(__file__).resolve().parents[1]
CLOCK = time.perf_counter_ns
MODEL = "fixture"
PROMPT = "Print BENCH_READY only."


def fixture(count):
    def event(delta, finish=None):
        row = dict(
            id="local",
            object="chat.completion.chunk",
            created=1790000000,
            model=MODEL,
            choices=[dict(index=0, delta=delta, finish_reason=finish)],
        )
        return b"data: " + json.dumps(row, separators=(",", ":")).encode() + b"\n\n"

    # Build frames outside the measured interval. Vary content so dropped,
    # duplicated and reordered deltas are detectable.
    words = ["BENCH_READY"] if count == 1 else [f"{i:04x}" for i in range(count)]
    data = event({"role": "assistant"})
    data += b"".join(event({"content": word}) for word in words)
    data += event({}, "stop") + b"data: [DONE]\n\n"
    return data, "".join(words).encode()


def contains_task(message):
    content = message.get("content")
    if isinstance(content, list):
        return any(part.get("text") == PROMPT for part in content)
    if content == PROMPT:
        return True
    if isinstance(content, str) and content.startswith("{"):
        try:
            obj = json.loads(content)
            return isinstance(obj, dict) and obj.get("task") == PROMPT
        except ValueError:
            return False
    return False


class Stream(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        server = self.server
        size = int(self.headers.get("Content-Length", 0))
        if not 0 < size <= 1_000_000:
            self.send_error(400)
            return
        raw = self.rfile.read(size)
        server.calls.append((CLOCK(), len(raw)))
        body = json.loads(raw)
        if (
            self.path != "/v1/chat/completions"
            or len(server.calls) != 1
            or body.get("model") != MODEL
            or body.get("tools")
            or not body.get("stream")
            or not any(contains_task(m) for m in body["messages"] if m["role"] == "user")
        ):
            self.send_error(400)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(self.server.data)))
        self.end_headers()
        self.wfile.write(self.server.data)


def configure(root, label, binary, port):
    home = root / label
    work = home / "work"
    work.mkdir(parents=True)
    url = f"http://127.0.0.1:{port}/v1"
    env = dict(
        HOME=str(home),
        PATH=os.environ["PATH"],
        TMPDIR=str(home),
        LANG="en_US.UTF-8",
        TERM="dumb",
        BENCH_FIXTURE="local",
    )
    cmd = [str(binary.absolute())]
    model = dict(id=MODEL, contextWindow=32768, maxTokens=8192)
    if label == "pi-bolt":
        agent = home / ".pi" / "agent"
        agent.mkdir(parents=True)
        route = dict(
            baseUrl=url,
            api="openai-completions",
            apiKey="BENCH_FIXTURE",
            models=[dict(model, name=MODEL, reasoning=False, input=["text"])],
        )
        (agent / "models.json").write_text(json.dumps({"providers": {"localbench": route}}))
        cmd += ["--offline", "-p", "--no-session", "--provider", "localbench",
                "--model", MODEL, "--thinking", "off", "--no-tools"]
    elif label == "dsh":
        env.update(DSH_HOME=str(home / ".dsh"), DSH_TELEMETRY_DISABLED="1")
        # Headless normally also requests a title. Match one turn, no tools.
        disabled = """session-title-llm tool-bash tool-pwsh tool-jobs tool-fs
                    tool-fs-search tool-skill tool-agent-team tool-subagent-control
                    tool-subagent tool-subagent-fork tool-workflow tool-todo tool-goal tool-web"""
        route = dict(
            baseURL=url,
            api="openai-completions",
            apiKeyEnv="BENCH_FIXTURE",
            retryPolicy=dict(mode="normal", maxRetries=0),
            models=[model],
        )
        patch = [
            dict(id="llm-pi-ai", config=dict(providers=dict(localbench=route))),
            dict(id="agent-default-model", config=dict(provider="localbench", model=MODEL)),
        ]
        patch.extend(dict(id=name, disabled=True) for name in disabled.split())
        overlay = home / "local.yml"
        overlay.write_text(json.dumps(patch))
        cmd += ["--profile", "headless", "--patch", str(overlay),
                "--permission-mode", "read-only", "--approval-policy", "never"]
    else:
        env.update(TOTEMCLI_NO_UPDATE_CHECK="1", TOTEMCLI_BASE_URL=url, TOTEMCLI_MODEL=MODEL)
    return cmd, env, work


def turn(server, runner):
    limit = 20
    cmd, env, work = runner
    server.calls = []
    first = None
    with tempfile.TemporaryFile() as errors, selectors.DefaultSelector() as selector:
        start = CLOCK()
        with subprocess.Popen(
            [*cmd, PROMPT],
            env=env,
            cwd=work,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=errors,
            start_new_session=True,
        ) as proc:
            try:
                selector.register(proc.stdout, selectors.EVENT_READ)
                if not selector.select(limit):
                    raise TimeoutError(cmd[0])
                head = os.read(proc.stdout.fileno(), 4096)
                if head:
                    first = CLOCK()
                tail, _ = proc.communicate(timeout=max(0, limit - (CLOCK() - start) / 1e9))
                end = CLOCK()
            finally:
                if proc.poll() is None:
                    os.killpg(proc.pid, signal.SIGKILL)
        if proc.returncode or len(server.calls) != 1 or not first:
            errors.seek(0)
            raise RuntimeError(cmd[0], proc.returncode, len(server.calls), errors.read(500))
    request, size = server.calls[0]

    def ms(t):
        return round((t - start) / 1e6, 4)

    return (
        dict(request_ms=ms(request), first_ms=ms(first), wall_ms=ms(end), request_bytes=size),
        head + tail,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--totem", type=Path, default=ROOT / "target/release/totemcli")
    for arg in ("baseline", "pi-bolt", "dsh"):
        parser.add_argument("--" + arg, type=Path)
    parser.add_argument("-n", type=int, default=20)
    args = parser.parse_args()
    if args.n < 1:
        parser.error("Expected a positive repetition count")
    with tempfile.TemporaryDirectory() as folder, HTTPServer(("127.0.0.1", 0), Stream) as server:
        runners = []
        for label in ("totem", "baseline", "pi-bolt", "dsh"):
            binary = getattr(args, label.replace("-", "_"))
            if binary:
                runners.append((label, configure(Path(folder), label, binary, server.server_port)))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        for count in [1, 6000]:
            server.data, expected = fixture(count)
            for i in range(-2, args.n):
                offset = i % len(runners)
                for label, runner in runners[offset:] + runners[:offset]:
                    row, answer = turn(server, runner)
                    if answer.rstrip(b"\r\n") != expected:
                        raise ValueError(
                            f"{label} returned different content ({len(answer)} bytes)"
                        )
                    if i >= 0:
                        print(
                            json.dumps(dict(client=label, events=count, trial=i, **row)), flush=True
                        )
        server.shutdown()


if __name__ == "__main__":
    main()
