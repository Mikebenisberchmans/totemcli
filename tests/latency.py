"""Compare binaries on an 82-column terminal. No inference, weights or credentials."""

import argparse
import fcntl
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
        self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *_):
        pass


def run(binary, folder, port):
    root = Path(folder) / "project"
    root.mkdir()
    env = dict(
        PATH=os.environ["PATH"],
        HOME=folder,
        TERM="xterm-256color",
        TOTEMCODE_BASE_URL=f"http://127.0.0.1:{port}/v1",
        TOTEMCODE_MODEL="local",
    )
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 82, 0, 0))

    def prompt():
        buf = bytearray()
        while "❯ ".encode() not in buf:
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
                if not args:
                    return {"launch": ready - start}
                os.write(master, b"/status\n")
                prompt()
                status = time.perf_counter_ns() - ready
                start = time.perf_counter_ns()
                os.write(master, b"test\n")
                reply = prompt()
                elapsed = time.perf_counter_ns() - start
                assert b"x" * 6000 in reply
                return {"saved /status": status, "6k deltas": elapsed}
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

    try:
        return {**measure(), **measure("--session", "latency")}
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
