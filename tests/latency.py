"""Compare binaries on an 82-column terminal. No inference, weights or credentials."""

import argparse
import fcntl
import json
import os
import pty
import select
import statistics
import struct
import subprocess
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Stream(BaseHTTPRequestHandler):
    body = (
        b'data: {"choices":[{"delta":{"content":"x"}}]}\n\n' * 6000
        + b"data: [DONE]\n\n"
    )

    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        mime = "text/event-stream"
        body = self.body
        if not payload["stream"]:
            edit = json.dumps({"before": "return old", "after": "return new"})
            body = json.dumps({"choices": [{"message": {"content": edit}}]}).encode()
            mime = "application/json"
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def run(binary, folder, port):
    root = Path(folder) / "project"
    root.mkdir()
    env = dict(
        PATH=os.environ["PATH"],
        HOME=folder,
        TOTEMCLI_NO_UPDATE_CHECK="1",
        TERM="xterm-256color",
        TOTEMCODE_BASE_URL=f"http://127.0.0.1:{port}/v1",
        TOTEMCODE_MODEL="local",
    )
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 82, 0, 0))

    def prompt():
        buf = bytearray()
        # A guide can redraw the prompt on every keystroke. Wait for readline
        # to start a new turn and finish placing the cursor in the empty draft.
        while b"\x1b[?2004h" not in buf or not buf.endswith(b"\r\x1b[4C\x1b[?2026l"):
            if not select.select([master], [], [], 10)[0]:
                raise TimeoutError("No ready prompt")
            buf.extend(os.read(master, 8192))
        return buf

    def measure(*args):
        start = time.perf_counter_ns()
        with subprocess.Popen(
            [binary, *args], cwd=root, env=env, stdin=slave, stdout=slave, stderr=slave
        ) as proc:
            try:
                prompt()
                ready = time.perf_counter_ns()
                measurements = {}
                if args:
                    os.write(master, b"/status\n")
                    prompt()
                    measurements["saved /status"] = time.perf_counter_ns() - ready
                else:
                    measurements["launch"] = ready - start
                start = time.perf_counter_ns()
                os.write(master, b"test\n")
                reply = prompt()
                elapsed = time.perf_counter_ns() - start
                # The composer can repaint between chunks. Only the synthetic
                # response produces this marker. Catch missing and repeated deltas.
                if reply.count(b"x") != 6000:
                    raise ValueError("Expected exactly 6,000 streamed deltas before the prompt")
                measurements["saved 6k deltas" if args else "6k deltas"] = elapsed
                return measurements
            finally:
                os.write(master, b"/quit\n")
                # macOS can wait for PTY output to drain when leaving raw mode.
                deadline = time.monotonic() + 3
                while proc.poll() is None and time.monotonic() < deadline:
                    if select.select([master], [], [], 0.01)[0]:
                        os.read(master, 8192)
                if proc.poll() is None:
                    proc.kill()
                    raise TimeoutError("CLI did not exit")
                if proc.returncode:
                    raise RuntimeError(f"CLI exited with {proc.returncode}")

    def checkpoint():
        source = root / "large.txt"
        source.write_text(("x" * 79 + "\n") * 1536 + "return old\n")

        def invoke(*args):
            return subprocess.run(
                [binary, *args],
                cwd=root,
                env=env,
                capture_output=True,
                check=True,
                timeout=10,
            ).stdout

        start = time.perf_counter_ns()
        diff = invoke(
            "--session", "large", "--file", source.name, "--edit", "update return"
        )
        saved = time.perf_counter_ns()
        restored = invoke("--resume", "large", "--diff")
        elapsed = time.perf_counter_ns() - saved
        if diff != restored or b"+return new" not in restored:
            raise ValueError("Restored proposal did not match")
        return {"save 120 KiB": saved - start, "resume 120 KiB": elapsed}

    try:
        return {**measure(), **measure("--session", "latency"), **checkpoint()}
    finally:
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("-n", type=int, default=30)
    args = parser.parse_args()
    if args.n < 1:
        parser.error("-n must be positive")
    samples = {p.resolve(): {} for p in args.binaries}
    with ThreadingHTTPServer(("127.0.0.1", 0), Stream) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        for i in range(args.n + 3):
            for binary in samples if i % 2 else reversed(samples):
                with tempfile.TemporaryDirectory() as d:
                    result = run(binary, d, server.server_port)
                    if i >= 3:
                        for key, value in result.items():
                            samples[binary].setdefault(key, []).append(value / 1e6)
        server.shutdown()
    for path, results in samples.items():
        print(path)
        for name, values in results.items():
            p95 = sorted(values)[(len(values) * 95 - 1) // 100]
            print(
                f"  {name:16s} p50 {statistics.median(values):7.2f} ms   p95 {p95:7.2f} ms"
            )
