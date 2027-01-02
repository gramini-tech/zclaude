#!/usr/bin/env python3
"""Gate 10: the daemon's cost, measured on this machine (tmp/plans/rust-build.md, "Gate 10").

Starts a fake Anthropic (streams an SSE reply in chunks), then the release daemon on a scratch home
pointed at it (CDECK_UPSTREAM_ANTHROPIC), and measures against the budgets:

  added latency to first byte, daemon vs direct   p50 <= 1 ms, p99 <= 5 ms
  resident memory                                 <= 15 MB idle, <= 40 MB with 20 concurrent streams
  idle CPU                                        ~0 over the idle window
  start to listening                              <= 50 ms
  release binary                                  <= 13.5 MB on macOS, 18 MB on Linux, 21.5 MB on Windows

and of a session's worker (a native session asking the same fake):

  order to its first request (process, boot, replay)  <= 60 ms
  resident memory, idle                               <= 25 MB
  resident memory while a reply streams               <= 40 MB
  threads, idle and while 20 commands are waited for  <= 12, and at most 8 more
  what a tool call costs beside its command           <= 25 ms, median (reply kept, judged, run, next request)

Usage: python3 rust/bench/gate10.py [--binary rust/target/release/cdeck] [--requests 400] [--idle 30]
Prints one table and exits non-zero when a budget is missed. Never touches ~/.cdeck or port 34317.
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
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

# The static Linux build carries its own C library and code for more kinds of machine.
BINARY_MB = {"linux": 18, "win32": 21.5}.get(sys.platform, 13.5)

CHUNKS = 20
CHUNK_GAP_S = 0.005
EVENT = b'event: content_block_delta\ndata: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello "}}\n\n'
START = b'event: message_start\ndata: {"type":"message_start","message":{"model":"claude-sonnet","usage":{"input_tokens":3}}}\n\n'
STOP = b'event: message_delta\ndata: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":20}}\n\nevent: message_stop\ndata: {"type":"message_stop"}\n\n'
BODY = json.dumps(
    {"model": "claude-sonnet-x", "max_tokens": 64, "stream": True, "messages": [{"role": "user", "content": "hi"}]}
).encode()


# A whole reply, as a worker's reader wants one; slow enough that the streaming memory can be sampled.
def frame(name: str, data: dict) -> bytes:
    return f"event: {name}\ndata: {json.dumps({'type': name, **data})}\n\n".encode()


WORKER_REPLY = [
    frame("message_start", {"message": {"id": "msg_gate", "model": "claude-sonnet", "usage": {"input_tokens": 3}}}),
    frame("content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}}),
    *[frame("content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": "hello " * 200}})] * 200,
    frame("content_block_stop", {"index": 0}),
    frame("message_delta", {"delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 20}}),
    frame("message_stop", {}),
]
# When a worker's request arrived and when its reply had gone out, by `time.perf_counter`.
ASKED: list[float] = []
REPLIED: list[float] = []
# The commands that the next replies to a worker call, a list for each reply; words once there is none.
CALLS: list[list[str]] = []
WAITS = 20


def calling(commands: list[str]) -> list[bytes]:
    """A reply that calls the shell once for each command."""
    calls = []
    for index, command in enumerate(commands):
        block = {"type": "tool_use", "id": f"toolu_{len(ASKED)}_{index}", "name": "shell", "input": {}}
        given = {"type": "input_json_delta", "partial_json": json.dumps({"run": command})}
        calls += [
            frame("content_block_start", {"index": index, "content_block": block}),
            frame("content_block_delta", {"index": index, "delta": given}),
            frame("content_block_stop", {"index": index}),
        ]
    end = {"delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 20}}
    return [WORKER_REPLY[0], *calls, frame("message_delta", end), WORKER_REPLY[-1]]


class FakeServer(ThreadingHTTPServer):
    def handle_error(self, request, client_address) -> None:  # noqa: ANN001 (socketserver's)
        """A client that has gone is no news: the daemon closes what it no longer needs."""
        if not isinstance(sys.exc_info()[1], ConnectionError):
            super().handle_error(request, client_address)


class FakeAnthropic(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args) -> None:
        pass

    def do_POST(self) -> None:  # noqa: N802 (http.server's name)
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        # Only a worker's request carries tools.
        worker = b'"tools"' in body
        if worker:
            ASKED.append(time.perf_counter())
        reply = WORKER_REPLY if worker else [START, *([EVENT] * CHUNKS), STOP]
        if worker and CALLS:
            reply = calling(CALLS.pop(0))
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        for piece in reply:
            self.wfile.write(b"%x\r\n%s\r\n" % (len(piece), piece))
            self.wfile.flush()
            time.sleep(CHUNK_GAP_S)
        self.wfile.write(b"0\r\n\r\n")
        if worker:
            REPLIED.append(time.perf_counter())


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


def threads(pid: int) -> int:
    if sys.platform == "linux":
        return len(os.listdir(f"/proc/{pid}/task"))
    out = subprocess.run(["ps", "-M", "-p", str(pid)], capture_output=True, text=True, check=True)
    return len(out.stdout.splitlines()) - 1


def cpu_seconds(pid: int) -> float:
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True, check=True)
    parts = out.stdout.strip().split(":")
    return sum(float(p) * 60**i for i, p in enumerate(reversed(parts)))


def start_daemon(binary: str, home: Path, upstream: int) -> tuple[subprocess.Popen, int, float]:
    env = {
        # Nothing of this machine's logins, settings or ~/.claude is read: both homes are scratch, and a session
        # that this is started from does not lend its own.
        **{k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC_", "CDECK_"))},
        "HOME": str(home),
        "CDECK_HOME": str(home),
        "CDECK_UPSTREAM_ANTHROPIC": f"http://127.0.0.1:{upstream}",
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


def api(home: Path, port: int, path: str, body: dict | None = None) -> dict:
    token = json.loads((home / "router" / "router.json").read_text())["token"]
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/__cdeck/api/{path}",
        data=None if body is None else json.dumps(body).encode(),
        headers={"authorization": f"Bearer {token}", "content-type": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as reply:  # noqa: S310 (loopback)
            return json.load(reply)
    except urllib.error.HTTPError as refused:
        raise RuntimeError(f"{path}: {refused.code} {refused.read().decode()}") from refused


def worker_pid(session: str) -> int | None:
    said = subprocess.run(["ps", "-A", "-o", "pid=,command="], capture_output=True, text=True, check=True).stdout
    for line in said.splitlines():
        if line.rstrip().endswith(f"session {session}"):
            return int(line.split()[0])
    return None


def said_and_ended(home: Path, port: int, session: str, item: str, measure=rss_mb) -> tuple[float, float]:  # noqa: ANN001
    """Say one thing and wait for the turn's end: ms to the worker's request, and the most of a measure meanwhile."""
    asked_before, peak = len(ASKED), 0.0
    began = time.perf_counter()
    api(home, port, f"sessions/{session}/orders",
        {"id": item, "at": "terminal", "do": "say", "content": [{"kind": "text", "text": "hi"}]})
    pid = None
    while time.perf_counter() - began < 30:
        pid = pid or worker_pid(session)
        if pid and worker_pid(session) == pid:
            peak = max(peak, measure(pid))
        now = api(home, port, f"sessions/{session}")["now"]
        if len(ASKED) > asked_before and now["state"] in ("idle", "failed"):
            if now["state"] == "failed":
                raise RuntimeError(f"the worker's turn failed: {now}")
            return (ASKED[asked_before] - began) * 1000, peak
        time.sleep(0.01)
    raise RuntimeError("the worker asked no model within 30 s: see daemon.log")


def worker_rows(home: Path, port: int, upstream: int) -> list[tuple[str, str, str, bool]]:
    session, first, work = f"gate{int(time.time())}", "first", home / "work"
    work.mkdir(exist_ok=True)
    # A project of its own: else the session takes the one around this folder for its project, with all it brings.
    subprocess.run(["git", "init", "-q", str(work)], check=True)
    # Only now, so that the rows before it are of a daemon without accounts: the fake as a server of one's own.
    server = {"url": f"http://127.0.0.1:{upstream}", "network": "lan", "standIn": "T4",
              "model": {"id": "fake", "contextWindow": 131072, "tools": True}}
    account = {"name": "gate", "provider": "local", "createdAt": "2026-12-25T00:00:00.000Z", "server": server}
    (home / "profiles.json").write_text(json.dumps({"version": 2, "profiles": {"gate": account}}))
    time.sleep(1)
    ground = {"is": "known", "project": str(work.resolve())}
    # The first session after an install unpacks the built-in skills, once. The one after it is the everyday start.
    for name in (first, session):
        api(home, port, "sessions", {"id": name, "ground": ground, "harness": "native", "tier": "T4"})
        start_ms, _ = said_and_ended(home, port, name, "one")
    pid = worker_pid(session)
    if pid is None:
        raise RuntimeError("the worker ended before it could be measured idle")
    time.sleep(1)
    idle, resting = rss_mb(pid), threads(pid)
    _, peak = said_and_ended(home, port, session, "two")
    CALLS.append([f"sleep 1.{one}" for one in range(WAITS)])
    _, waiting = said_and_ended(home, port, session, "three", threads)
    first_call = len(ASKED)
    CALLS.extend([f"echo {one}"] for one in range(WAITS))
    said_and_ended(home, port, session, "four")
    costs = [asked - replied for asked, replied in zip(ASKED[first_call + 1 :], REPLIED[first_call:])]
    cost, _ = percentiles([ms * 1000 for ms in costs])
    api(home, port, f"sessions/{session}/orders", {"id": "end", "at": "terminal", "do": "end"})
    return [
        ("worker: order to request", f"{start_ms:.1f} ms", "<= 60 ms", start_ms <= 60),
        ("worker: resident, idle", f"{idle:.1f} MB", "<= 25 MB", idle <= 25),
        ("worker: resident, streaming", f"{peak:.1f} MB", "<= 40 MB", 0 < peak <= 40),
        ("worker: threads, idle", str(resting), "<= 12", resting <= 12),
        (f"worker: threads, {WAITS} waits", f"{waiting:.0f}", "<= idle + 8", waiting <= resting + 8),
        ("worker: a tool call's cost", f"{cost:.1f} ms", "<= 25 ms", cost <= 25),
    ]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="rust/target/release/cdeck")
    parser.add_argument("--requests", type=int, default=400)
    parser.add_argument("--idle", type=int, default=30)
    args = parser.parse_args()

    fake = FakeServer(("127.0.0.1", 0), FakeAnthropic)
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
        workers = worker_rows(home, port, upstream)
        time.sleep(1)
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
            ("release binary", f"{size_mb:.1f} MB", f"<= {BINARY_MB} MB", size_mb <= BINARY_MB),
            *workers,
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
