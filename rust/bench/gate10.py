#!/usr/bin/env python3
"""Gate 10: the daemon's cost, measured on this machine (tmp/plans/rust-build.md, "Gate 10").

Starts a fake Anthropic (streams an SSE reply in chunks), then the release daemon on a scratch home
pointed at it (ZCLAUDE_UPSTREAM_ANTHROPIC), and measures against the budgets:

  added latency to first byte, daemon vs direct   p50 <= 1 ms, p99 <= 5 ms
  resident memory                                 <= 15 MB idle, <= 40 MB with 20 concurrent streams
  idle CPU                                        ~0 over the idle window
  start to listening                              <= 50 ms
  release binary                                  <= 8 MB

Usage: python3 rust/bench/gate10.py [--binary rust/target/release/zclaude] [--requests 400] [--idle 30]
Prints one table and exits non-zero when a budget is missed. Never touches ~/.zclaude or port 34317.
"""

import argparse
import json
import os
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

CHUNKS = 20
CHUNK_GAP_S = 0.005
EVENT = b'event: content_block_delta\ndata: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello "}}\n\n'
START = b'event: message_start\ndata: {"type":"message_start","message":{"model":"claude-sonnet","usage":{"input_tokens":3}}}\n\n'
STOP = b'event: message_delta\ndata: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":20}}\n\nevent: message_stop\ndata: {"type":"message_stop"}\n\n'
BODY = json.dumps(
    {"model": "claude-sonnet-x", "max_tokens": 64, "stream": True, "messages": [{"role": "user", "content": "hi"}]}
).encode()


class FakeAnthropic(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args) -> None:
        pass

    def do_POST(self) -> None:  # noqa: N802 (http.server's name)
        self.rfile.read(int(self.headers.get("content-length", 0)))
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        for piece in [START, *([EVENT] * CHUNKS), STOP]:
            self.wfile.write(b"%x\r\n%s\r\n" % (len(piece), piece))
            self.wfile.flush()
            time.sleep(CHUNK_GAP_S)
        self.wfile.write(b"0\r\n\r\n")


def first_byte_ms(port: int) -> float:
    """One streamed turn over a fresh connection: milliseconds from sending to the first body byte."""
    with socket.create_connection(("127.0.0.1", port)) as conn:
        conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        head = (
            f"POST /v1/messages HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\n"
            f"anthropic-version: 2023-06-01\r\nx-api-key: bench\r\ncontent-length: {len(BODY)}\r\n"
            "connection: close\r\n\r\n"
        ).encode()
        began = time.perf_counter()
        conn.sendall(head + BODY)
        seen = b""
        first = None
        while True:
            data = conn.recv(65536)
            if not data:
                break
            seen += data
            if first is None and b"\r\n\r\n" in seen and len(seen) > seen.index(b"\r\n\r\n") + 4:
                first = (time.perf_counter() - began) * 1000
        if first is None or b"message_stop" not in seen:
            raise RuntimeError(f"incomplete reply from port {port}: {seen[:200]!r}")
        return first


def percentiles(samples: list[float]) -> tuple[float, float]:
    ordered = sorted(samples)
    return statistics.median(ordered), ordered[min(len(ordered) - 1, int(len(ordered) * 0.99))]


def rss_mb(pid: int) -> float:
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True, check=True)
    return int(out.stdout.strip()) / 1024


def cpu_seconds(pid: int) -> float:
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True, check=True)
    parts = out.stdout.strip().split(":")
    return sum(float(p) * 60**i for i, p in enumerate(reversed(parts)))


def start_daemon(binary: str, home: Path, upstream: int) -> tuple[subprocess.Popen, int, float]:
    env = {
        **os.environ,
        # Both homes scratch: nothing of this machine's logins, settings or ~/.claude is read.
        "HOME": str(home),
        "ZCLAUDE_HOME": str(home),
        "ZCLAUDE_UPSTREAM_ANTHROPIC": f"http://127.0.0.1:{upstream}",
    }
    state = home / "router" / "router.json"
    # macOS assesses a freshly linked binary on its first launch (seconds); a daemon is started
    # long after install, so one untimed run keeps that out of the measured start.
    subprocess.run([binary, "--version"], env=env, capture_output=True, check=False, timeout=60)
    began = time.perf_counter()
    log = open(home / "daemon.log", "w")  # noqa: SIM115 (kept open for the daemon's life)
    proc = subprocess.Popen([binary, "router", "serve", "--port", "0"], env=env, stderr=log)
    while not state.exists():
        if proc.poll() is not None or time.perf_counter() - began > 5:
            raise RuntimeError("the daemon did not start")
        time.sleep(0.0005)
    port = json.loads(state.read_text())["port"]
    while True:
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.05).close()
            break
        except OSError:
            time.sleep(0.0005)
    return proc, port, (time.perf_counter() - began) * 1000


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="rust/target/release/zclaude")
    parser.add_argument("--requests", type=int, default=400)
    parser.add_argument("--idle", type=int, default=30)
    args = parser.parse_args()

    fake = ThreadingHTTPServer(("127.0.0.1", 0), FakeAnthropic)
    threading.Thread(target=fake.serve_forever, daemon=True).start()
    upstream = fake.server_address[1]
    home = Path(tempfile.mkdtemp(prefix="gate10-", dir=Path("tmp").resolve() if Path("tmp").is_dir() else None))
    proc, port, start_ms = start_daemon(args.binary, home, upstream)
    rows: list[tuple[str, str, str, bool]] = []
    try:
        idle_rss = rss_mb(proc.pid)
        for _ in range(20):  # warm both paths
            first_byte_ms(upstream)
            first_byte_ms(port)
        direct, routed = [], []
        for _ in range(args.requests):
            direct.append(first_byte_ms(upstream))
            routed.append(first_byte_ms(port))
        added = [r - d for r, d in zip(routed, direct)]
        p50, p99 = percentiles(added)
        peak = [0.0]
        done = threading.Event()

        def sample() -> None:
            while not done.is_set():
                peak[0] = max(peak[0], rss_mb(proc.pid))
                time.sleep(0.02)

        sampler = threading.Thread(target=sample)
        sampler.start()
        streams = [threading.Thread(target=first_byte_ms, args=(port,)) for _ in range(20)]
        for t in streams:
            t.start()
        for t in streams:
            t.join()
        done.set()
        sampler.join()
        cpu_before = cpu_seconds(proc.pid)
        time.sleep(args.idle)
        idle_cpu = cpu_seconds(proc.pid) - cpu_before
        size_mb = Path(args.binary).stat().st_size / 1_048_576
        rows = [
            ("added first byte p50", f"{p50:.3f} ms", "<= 1 ms", p50 <= 1),
            ("added first byte p99", f"{p99:.3f} ms", "<= 5 ms", p99 <= 5),
            ("resident, idle", f"{idle_rss:.1f} MB", "<= 15 MB", idle_rss <= 15),
            ("resident, 20 streams", f"{peak[0]:.1f} MB", "<= 40 MB", peak[0] <= 40),
            (f"CPU over {args.idle} s idle", f"{idle_cpu:.2f} s", "~0 (<= 0.05 s)", idle_cpu <= 0.05),
            ("start to listening", f"{start_ms:.1f} ms", "<= 50 ms", start_ms <= 50),
            ("release binary", f"{size_mb:.1f} MB", "<= 8 MB", size_mb <= 8),
        ]
    finally:
        proc.terminate()
        proc.wait(timeout=5)
        fake.shutdown()
        if proc.returncode not in (0, -15):
            print((home / "daemon.log").read_text()[-3000:], file=sys.stderr)
        shutil.rmtree(home, ignore_errors=True)
    width = max(len(r[0]) for r in rows)
    print(f"gate 10 ({args.requests} turns, {CHUNKS} chunks each, binary {args.binary})")
    for name, value, budget, ok in rows:
        print(f"  {name:<{width}}  {value:>10}  {budget:<15} {'ok' if ok else 'MISSED'}")
    return 0 if all(r[3] for r in rows) else 1


if __name__ == "__main__":
    sys.exit(main())
