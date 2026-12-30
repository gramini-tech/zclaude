#!/usr/bin/env python3
"""What waits in the core is awaited: no thread is held for a program, the network, a model, a person or a timer.

    python3 scripts/async-core.py            what the commit hook runs: exit 1 on a wait that holds a thread
    python3 scripts/async-core.py selftest   plant each word and see it caught

The core is `CORE`: what runs in the daemon and in a session's worker. Tests may wait as they like. A place that has a
reason to hold a thread is in `EXCEPTED` with that reason and how often it does; one that no longer does is struck off.
"""

import pathlib
import re
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
CORE = ["native", "session", "harness", "router", "house", "model/door.rs", "model/lines.rs", "model/pool.rs", "model/proc.rs"]

# Each with what to use in its place.
WORDS = {
    "block_on": (r"\bblock_on\s*\(", "await it"),
    "sleep": (r"\bthread::sleep\s*\(|\buse std::thread::(?:\{[^}]*\b)?sleep\b", "tokio::time::sleep"),
    "thread": (r"\bthread::(?:spawn|scope|Builder)\b|\buse std::thread::(?:\{[^}]*\b)?(?:spawn|scope|Builder)\b",
               "tokio::spawn, or model::pool for a short piece that reads or computes"),
    "pool": (r"\bspawn_blocking\b|\bblock_in_place\b", "model::pool, which knows its threads"),
    "condvar": (r"\bCondvar\b|\bBarrier\b", "tokio::sync::{watch, Notify}"),
    "channel": (r"\.recv_timeout\s*\(|\bblocking_(?:recv|send|lock|read|write)\s*\(|\bstd::sync::mpsc\b", "tokio::sync"),
    "socket": (r"\bstd::net::(?:\{[^}]*)?(?:Tcp|Udp)|\bstd::os::unix::net\b|\breqwest::blocking\b|\bweb::waiting\b", "tokio::net, reqwest"),
    "program": (r"\bproc::(?:run|output)\s*\(|\bside_by_side\s*\(|\.wait_with_output\s*\(\)|\.wait\(\)\??;"
                r"|\bCommand::new\((?:[^;{}]|\{\})*?\.(?:status|output)\(\)", "model::proc::awaited"),
}

A_LOOK = "one look with a limit of its own, in a piece on the blocking pool"
A_PROGRAM = "a process of its own that does this one thing"
SITTING = "beside the terminal that a person's Claude Code runs in, which is no runtime's"
EXCEPTED = {
    ("native/keep.rs", "program"): (2, A_PROGRAM),
    ("native/keep.rs", "sleep"): (2, A_PROGRAM),
    ("native/keep.rs", "thread"): (1, A_PROGRAM),
    ("native/keep/screen.rs", "program"): (1, A_PROGRAM),
    ("native/keep/screen.rs", "sleep"): (1, A_PROGRAM),
    ("native/keep/screen.rs", "thread"): (1, A_PROGRAM),
    ("native/undo.rs", "program"): (1, A_LOOK),
    ("native/facts.rs", "program"): (1, A_LOOK),
    ("native/shell_env.rs", "program"): (1, A_LOOK),
    ("native/tools/look.rs", "program"): (1, "searches read the disk, each on a processor of its own"),
    ("native/boot/mod.rs", "thread"): (1, "three readers of the disk side by side, for one start"),
    ("native/opinion/gates/ask.rs", "program"): (1, A_LOOK),
    ("native/opinion/gates/disk.rs", "program"): (1, A_LOOK),
    ("native/opinion/gates/signals.rs", "program"): (2, A_LOOK),
    ("session/container/image.rs", "program"): (5, "podman, asked by the process outside a container, which has nothing else to do"),
    ("session/log.rs", "sleep"): (1, "the lock of a log, which is somebody's for an instant only"),
    ("session/talk.rs", "sleep"): (1, "the client at a person's terminal"),
    ("session/worker.rs", "block_on"): (1, "where a worker's runtime starts"),
    ("harness/agent/rows.rs", "program"): (1, A_LOOK),
    ("harness/claude_code/processes.rs", "program"): (1, A_LOOK),
    ("harness/claude_code/seat/mod.rs", "block_on"): (1, SITTING),
    ("harness/claude_code/seat/mod.rs", "sleep"): (1, SITTING),
    ("harness/claude_code/seat/mod.rs", "thread"): (1, SITTING),
    ("router/sessions/door.rs", "sleep"): (1, "the lock of a log, which is somebody's for an instant only"),
    ("router/sessions/projects.rs", "program"): (1, A_LOOK),
    ("house/mod.rs", "sleep"): (1, "a second house waits for the first, in a process or a piece of its own"),
    ("house/start.rs", "block_on"): (1, "where the house's runtime starts"),
    ("house/start.rs", "program"): (1, A_LOOK),
    ("house/write.rs", "program"): (1, A_LOOK),
    ("model/door.rs", "socket"): (2, "listening waits for nobody; calling is the client's, a process of its own"),
    ("model/pool.rs", "pool"): (3, "the pool itself"),
    ("model/proc.rs", "program"): (1, "what a look is made of"),
    ("model/proc.rs", "sleep"): (1, "what a look is made of"),
    ("model/proc.rs", "thread"): (3, "what a look is made of"),
    ("native/fence/landlock.rs", "thread"): (1, "a fence is put around the thread that asks for one"),
}


def without_tests(text):
    """The text with its comments and its test items blanked, so that lines keep their numbers."""
    blank = lambda found: re.sub(r"[^\n]", " ", found.group())
    text = re.sub(r"//[^\n]*", blank, text)
    for start in [found.start() for found in re.finditer(r"#\[(?:cfg\((?:all\()?test\b[^\]]*|test|tokio::test[^\]]*)\]", text)]:
        end = re.compile(r"[;{]").search(text, start)
        if end and end.group() == "{":
            depth, at = 0, end.start()
            while at < len(text):
                depth += {"{": 1, "}": -1}.get(text[at], 0)
                at += 1
                if depth == 0:
                    break
            text = text[:start] + re.sub(r"[^\n]", " ", text[start:at]) + text[at:]
    return text


def is_test(path):
    return "tests" in path.parts or path.stem.endswith(("tests", "testkit")) or path.stem.startswith("fake_")


def places(source):
    """Every wait in the core that holds a thread: (file, word) and its lines."""
    found = {}
    for part in CORE:
        at = source / part
        for path in sorted(at.rglob("*.rs")) if at.is_dir() else [at]:
            name = path.relative_to(source)
            if is_test(name) or not path.is_file():
                continue
            text = without_tests(path.read_text(encoding="utf-8"))
            for word, (pattern, _) in WORDS.items():
                lines = [text.count("\n", 0, one.start()) + 1 for one in re.finditer(pattern, text)]
                if lines:
                    found[name.as_posix(), word] = lines
    return found


def faults(source, excepted):
    found = places(source)
    said = []
    for (name, word), lines in found.items():
        may = excepted.get((name, word), (0, ""))[0]
        if len(lines) > may:
            where = ", ".join(map(str, lines))
            said.append(f"rust/src/{name}:{where}: holds a thread while it waits ({word}): {WORDS[word][1]}")
    for (name, word), (may, _) in excepted.items():
        has = len(found.get((name, word), []))
        if has < may:
            said.append(f"scripts/async-core.py: {name} has {has} of {may} excepted ({word}): strike it off")
    return said


PLANTS = {
    "block_on": ["Handle::current().block_on(work)"],
    "sleep": ["std::thread::sleep(LIMIT)", "use std::thread::{self, sleep};"],
    "thread": ["std::thread::spawn(move || work())", "thread::scope(|all| all)"],
    "pool": ["tokio::task::spawn_blocking(work)"],
    "condvar": ["struct Done(Condvar);"],
    "channel": ["hear.recv_timeout(LIMIT)", "hear.blocking_recv()", "use std::sync::mpsc;"],
    "socket": ["std::net::TcpStream::connect(at)", "use std::os::unix::net::UnixStream;", "web::waiting().build()"],
    "program": ["proc::run(&mut git, None, LIMIT)", "let _ = child.wait();", 'Command::new("git")\n    .arg("x")\n    .output()'],
}
FINE = """// block_on( in a comment
async fn a() { tokio::time::sleep(LIMIT).await; child.wait().await?; proc::awaited(git, None, LIMIT).await; }
#[cfg(test)]
mod tests { fn a() { if x { std::thread::sleep(LIMIT); } } }
fn b() { answer.status(); }
"""


def selftest():
    with tempfile.TemporaryDirectory() as folder:
        source = pathlib.Path(folder)
        (source / "native").mkdir()
        one = source / "native" / "one.rs"
        one.write_text(FINE, encoding="utf-8")
        assert faults(source, {}) == [], "it refuses what is fine"
        for word, plants in PLANTS.items():
            for plant in plants:
                one.write_text(f"{FINE}\nfn c() {{ {plant} }}\n", encoding="utf-8")
                assert any(f"({word})" in said for said in faults(source, {})), f"it does not see {plant!r}"
                assert faults(source, {("native/one.rs", word): (1, "")}) == [], "an excepted place is refused"
        one.write_text(FINE, encoding="utf-8")
        assert faults(source, {("native/one.rs", "sleep"): (1, "")}), "an exception that is over stays"
    assert set(PLANTS) == set(WORDS), "a word without a plant"


if __name__ == "__main__":
    if sys.argv[1:] == ["selftest"]:
        selftest()
        sys.exit(0)
    wrong = faults(ROOT / "rust" / "src", EXCEPTED)
    print(*wrong, sep="\n", end="\n" if wrong else "")
    sys.exit(1 if wrong else 0)
