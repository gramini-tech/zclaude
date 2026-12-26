#!/usr/bin/env python3
"""The structure and complexity gate for the Rust code: big-code-analysis for functions and files, rustqual for modules.

    python3 scripts/quality.py check      what the commit hook runs: exit 1 on a new or worse breach, or a stale ledger
    python3 scripts/quality.py less       strike off the ledger what is fixed, and follow what moved to another file
    python3 scripts/quality.py selftest   plant one breach of each kind and see each one caught

`rust/quality.ledger` holds the breaches that were there when the gate came (27 Dec 2026), one a line. It only shrinks:
no command adds to it, and the hook refuses a commit that makes it longer. The limits are in `rust/bca.toml`, the layers
in `rust/rustqual.toml`. Comments that switch either tool off in the source are refused.
"""

import collections
import concurrent.futures
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
RUST = ROOT / "rust"
LEDGER = "rust/quality.ledger"
TOOLS = {"bca": ("big-code-analysis-cli", "2.7.0"), "rustqual": ("rustqual", "1.12.1")}
# One number for a whole module moves when some other module changes. The layer rule names the import itself.
WHOLE_MODULE = {"SDP", "COUPLING", "CYCLE"}
METRIC = re.compile(r"(?P<file>[^:]+)(?::\d+(?:-\d+)?)?: (?P<what>.*: )?(?P<metric>[\w.]+) = (?P<value>[\d.]+) \(limit .*\)")
FINDING = re.compile(r"  (?P<file>[^ :]+):\d+  (?P<kind>[A-Z_]+)(?:  (?P<rest>.*))?")
SWITCHED_OFF = re.compile(r"//.*(?:\bqual:(?:allow|api|test_helper|recursive|inverse)|\bbca:\s*suppress|#\s*lizard forgives)")


class Broken(Exception):
    """The gate could not judge. It never passes then."""


def run(arguments, cwd, fine):
    try:
        done = subprocess.run(arguments, cwd=cwd, capture_output=True, text=True, encoding="utf-8", timeout=120)
    except FileNotFoundError:
        crate, version = TOOLS[arguments[0]]
        raise Broken(f"{arguments[0]} is missing: cargo install --locked {crate}@{version}") from None
    if done.returncode not in fine:
        raise Broken(f"{' '.join(arguments)} ended with {done.returncode}:\n{done.stderr[-2000:]}{done.stdout[-500:]}")
    return done.stdout


def right_version(tool):
    crate, version = TOOLS[tool]
    first = run([tool, "--version"], ROOT, {0}).splitlines()[0]
    if first.split()[-1] != version:
        raise Broken(f"{first} is installed and the ledger was made with {version}: cargo install --locked {crate}@{version}")


def metrics(crate):
    """Lines of `<file> <function>: <metric>` with how far each is, from big-code-analysis."""
    right_version("bca")
    said = run(["bca", "check", "--config", str(RUST / "bca.toml"), "--no-suppress", "--strict", "--no-summary",
                "--no-remediation", "src", *(["win/src"] if (crate / "win").is_dir() else [])], crate, {0, 2})
    for line in filter(None, said.splitlines()):
        found = METRIC.fullmatch(line)
        if not found:
            raise Broken(f"bca said something this script cannot read: {line}")
        name = found["file"].removeprefix("./")
        yield f"{name} {found['what'] or ''}{found['metric']}", round(float(found["value"]), 1)


def structure(crate):
    """Lines of `<file> <kind> <detail>`, from rustqual."""
    right_version("rustqual")
    said = run(["rustqual", "--config", str(RUST / "rustqual.toml"), "--findings", "."], crate, {0, 1})
    for line in filter(str.strip, said.splitlines()):
        if line.startswith("═══") or line.split()[0] in WHOLE_MODULE:
            continue
        found = FINDING.fullmatch(line)
        if not found:
            raise Broken(f"rustqual said something this script cannot read: {line}")
        # `617 lines` and `3 stmts` are how far it is, and may fall.
        far = re.match(r"(\d+) (.*)", found["rest"] or "")
        rest, value = (far[2], float(far[1])) if far else (found["rest"], None)
        yield " ".join(filter(None, (found["file"], found["kind"], rest))), value


def measure(crate):
    """Every breach with its values, highest first: two closures of one function share a name."""
    with concurrent.futures.ThreadPoolExecutor() as pool:
        both = [pool.submit(lambda tool: list(tool(crate)), tool) for tool in (metrics, structure)]
        breaches = collections.defaultdict(list)
        for one in both:
            for key, value in one.result():
                breaches[key].append(value or 0)
    return {key: sorted(values, reverse=True) for key, values in breaches.items()}


def read(text):
    breaches = collections.defaultdict(list)
    for line in text.splitlines():
        if line and not line.startswith("#"):
            key, _, value = line.partition(" = ")
            breaches[key].append(float(value or 0))
    return {key: sorted(values, reverse=True) for key, values in breaches.items()}


def write(breaches):
    lines = [f"{key} = {value}" if value else key for key, values in breaches.items() for value in values]
    return "".join(f"{line}\n" for line in sorted(lines))


def compare(known, now):
    """What is new or worse, and what the ledger still holds although it is better or gone."""
    worse, better = [], []
    for key in sorted(known.keys() | now.keys()):
        was, is_ = known.get(key, []), now.get(key, [])
        for at in range(max(len(was), len(is_))):
            old, new = (values[at] if at < len(values) else None for values in (was, is_))
            if old is None or (new is not None and new > old):
                worse.append(f"{key}{f' = {new}' if new else ''}{f' (was {old})' if old else ''}")
            elif new is None or new < old:
                better.append(key)
    return worse, better


def switched_off(crate):
    for path in sorted(crate.glob("src/**/*.rs")) + sorted(crate.glob("win/src/**/*.rs")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if SWITCHED_OFF.search(line):
                yield f"{path.relative_to(crate)}:{number}: {line.strip()}"


def grown():
    """How many lines longer the staged ledger is than the committed one."""
    def lines(revision):
        shown = subprocess.run(["git", "show", f"{revision}:{LEDGER}"], cwd=ROOT, capture_output=True, text=True, encoding="utf-8")
        return len(shown.stdout.splitlines()) if shown.returncode == 0 else None
    before, staged = lines("HEAD"), lines("")
    return 0 if before is None or staged is None else staged - before


def check():
    off = list(switched_off(RUST))
    worse, better = compare(read((ROOT / LEDGER).read_text(encoding="utf-8")), measure(RUST))
    longer = grown()
    for title, lines in (("New or worse. Make the code simpler:", worse),
                         ("Fixed or moved. Settle them with `python3 scripts/quality.py less` and stage the ledger:", better),
                         ("A comment that switches the gate off. Take it out:", off),
                         ("The ledger may only shrink:", [f"{longer} lines more than the last commit"] if longer > 0 else [])):
        if lines:
            print(title, *(f"  {line}" for line in lines), sep="\n")
    return 1 if worse or better or off or longer > 0 else 0


def moved(known, now):
    """The ledger with each breach under the file that it stands in now: code that moves takes its lines along."""
    here = collections.defaultdict(list)
    for key in now.keys() - known.keys():
        here[key.partition(" ")[2]].append(key)
    out = {}
    for key, values in sorted(known.items()):
        there = here.get(key.partition(" ")[2]) if key not in now else None
        out[there.pop() if there else key] = values
    return out


def less():
    ledger = ROOT / LEDGER
    known, now = read(ledger.read_text(encoding="utf-8")), measure(RUST)
    kept = {key: [min(pair) for pair in zip(values, now[key])] for key, values in moved(known, now).items() if key in now}
    text = write(kept)
    ledger.write_text(text, encoding="utf-8")
    print(f"{sum(map(len, known.values()))} -> {len(text.splitlines())} known breaches")
    return 0


PLANTED = {
    "src/model/mod.rs": """
        use crate::router::Wide;
        pub fn upward(wide: &Wide) -> usize { wide.a }
        pub fn many(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8) -> u8 { a ^ b ^ c ^ d ^ e ^ f }
        pub fn deep(x: i32) -> i32 {
            let mut n = 0;
            for i in 0..x { if i > 1 { for j in 0..i { if j > 2 { while n < j { if n == 5 { n += 2; } else { n += 1; } } } } } }
            n
        }
        pub fn nobody_calls_this() -> u8 { 1 }
    """,
    "src/router/mod.rs": """
        pub struct Wide { pub a: usize }
        pub fn first(text: &str) -> usize {
            let mut n = 0;
            for c in text.chars() {
                if c.is_ascii_digit() { n += 1; } else if c == '-' { n += 2; }
            }
            let wide = text.len() + n;
            wide * 3 + n
        }
        pub fn second(text: &str) -> usize {
            let mut n = 0;
            for c in text.chars() {
                if c.is_ascii_digit() { n += 1; } else if c == '-' { n += 2; }
            }
            let wide = text.len() + n;
            wide * 3 + n
        }
    """,
    "src/lib.rs": "pub mod model;\npub mod router;\n",
    "Cargo.toml": '[package]\nname = "planted"\nversion = "0.0.0"\nedition = "2024"\n',
}
CAUGHT = ("model/mod.rs deep: cognitive", "model/mod.rs many: nargs", "model/mod.rs ARCHITECTURE layer model",
          "model/mod.rs DEAD_CODE", "router/mod.rs DUPLICATE")


def selftest():
    with tempfile.TemporaryDirectory() as folder:
        crate = pathlib.Path(folder)
        for name, text in PLANTED.items():
            (crate / name).parent.mkdir(parents=True, exist_ok=True)
            (crate / name).write_text(text, encoding="utf-8")
        found = measure(crate)
        missed = [want for want in CAUGHT if not any(want in key for key in found)]
        (crate / "src/lib.rs").write_text("// qual:allow(srp)\n// bca: suppress\nfn fine() {}\n", encoding="utf-8")
        if len(list(switched_off(crate))) != 2:
            missed.append("a comment that switches the gate off")
    same = {"a": [3.0, 2.0], "b": [0]}
    for known, now, wanted in ((same, same, (0, 0)), (same, {"a": [3.0, 2.5], "b": [0]}, (1, 0)), (same, {"a": [3.0]}, (0, 2)),
                               (same, {**same, "c": [0]}, (1, 0)), (same, {"a": [3.0, 1.0], "b": [0]}, (0, 1))):
        if tuple(map(len, compare(known, now))) != wanted:
            missed.append(f"{known} beside {now}")
    if moved({"old f: n": [3.0], "x g: n": [1.0]}, {"new f: n": [3.0], "y h: n": [1.0]}) != {"new f: n": [3.0], "x g: n": [1.0]}:
        missed.append("a breach that moved with its function")
    if read(write(same)) != same:
        missed.append("the ledger read back")
    print("missed:\n  " + "\n  ".join(missed) if missed else "every planted breach is caught")
    return 1 if missed else 0


if __name__ == "__main__":
    try:
        sys.exit({"check": check, "less": less, "selftest": selftest}[sys.argv[1] if len(sys.argv) > 1 else "check"]())
    except Broken as why:
        sys.exit(f"quality gate: {why}")
