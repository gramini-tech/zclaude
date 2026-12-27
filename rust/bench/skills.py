#!/usr/bin/env python3
"""The pack of skills and rules that ships inside cdeck (rust/assets/skills.bin and skills.list).

The private skills repository stays their one home; this makes what is published from it.

    python3 rust/bench/skills.py --names FILE            make the pack and its list
    python3 rust/bench/skills.py --names FILE --out DIR  the same, written elsewhere
    python3 rust/bench/skills.py --check                 exit 1 when the committed pack is not what
                                                         the folder makes
    python3 rust/bench/skills.py --self-test             the rules, on a made-up folder

`--from DIR` is the skills folder (default ~/.claude/claude-skills). `--names FILE` holds one private
name a line, `#` starts a comment; the file is never committed. Nothing is written when any text holds
a name, a mail address, a home path or a host name of somebody's own network: each is printed with its
file and line, and the text is changed in the skills repository.

What goes in is a list of what may (SHIPPED), so a new file over there is not published until it is
named here. Rule files lose their `Why`, `Origin` and `Held by` lines, which quote private work.

The pack is `CDSK1\\n` and a zlib stream of entries, each `<x or -> <bytes> <path>\\n` and the bytes.
"""

import argparse
import hashlib
import re
import shutil
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

ASSETS = Path(__file__).resolve().parent.parent / "assets"
SOURCE = Path.home() / ".claude" / "claude-skills"
MAGIC = b"CDSK1\n"
BIN, LIST = "skills.bin", "skills.list"

# Patterns below the skills folder. A trailing "?" says that the file need not exist.
SHIPPED = (
    "ai-rules/rules/*.md",
    "ai-rules/rules/packs/*.md",
    # The guards themselves are in the program; the gates below read this one file of theirs.
    "ai-rules/hooks/portable.py",
    "ai-rules/gates/*.py",
    "ai-rules/gates/pre-commit",
    "ai-rules/templates/*.md",
    "ai-rules/templates/config/*.toml",
    "plan/SKILL.md",
    "plan/considerations.md",
    "plan/template.md",
    "plan/overlay-template.md",
    "plan/playbook.json?",
    "arch-review/SKILL.md",
    "arch-review/playbook.json?",
    "arch-review/requirements.txt",
    "arch-review/node-tools.txt",
    "arch-review/bin/*",
    "arch-review/assets/*",
    "arch-review/references/*.md",
    "arch-review/references/*.json",
    "arch-review/scripts/**/*.py",
    "distributed_caps/SKILL.md",
    "distributed_caps/bin/*.py",
    "distributed_caps/probes/*",
    "patent-builder/SKILL.md",
    "patent-builder/playbook.json?",
    "patent-builder/bin/*.py",
    "patent-builder/hooks/*.py",
    "patent-builder/references/*.md",
)
NEVER_IN = {"__pycache__", "tests", "tmp", ".venv", "node_modules", "memory", "state"}

# A text that points at a page which is not shipped says so instead.
REWRITTEN = {
    "patent-builder/SKILL.md": (
        "[`POSITION.md`](POSITION.md)",
        "`POSITION.md` (your own page, none ships with cdeck: write one beside this file if you have rules of your own)",
    ),
}

WITHOUT = re.compile(r"^(\s+)(Why|Origin|Held by):")
MAIL = re.compile(r"(?<![\w.+-])([A-Za-z0-9._%+-]+)@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,})")
MAIL_FREE_DOMAINS = re.compile(r"(^|\.)(example\.(com|org|net)|invalid|test)$")
HOME = re.compile(r"(?:/Users/|/home/|[A-Za-z]:\\{1,2}Users\\{1,2})([A-Za-z][A-Za-z0-9._-]*)")
NOBODY = {"me", "you", "user", "users", "name", "runner", "shared", "public", "x", "u", "default", "someone"}
HOSTS = (
    re.compile(r"(?<![\w.-])([a-z0-9-]+\.)+(lan|ts\.net|internal)(?![\w-]|\.\w)", re.IGNORECASE),
    # `.local` is also a word of code (threading.local), so it needs the look of a machine's name.
    re.compile(r"(?:(?<=@)|(?<=//)|(?<=ssh ))[a-z0-9-]+\.local(?![\w-]|\.\w)", re.IGNORECASE),
    re.compile(r"(?<![\w.-])[a-z0-9]+(?:-[a-z0-9]+)+\.local(?![\w-]|\.\w)", re.IGNORECASE),
    re.compile(
        r"(?<![\d.])(?:192\.168|10\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7]))"
        r"\.\d{1,3}\.\d{1,3}(?![\d./])"
    ),
)
# What the owner said or ruled on a day: a record of the private repository, also when a line break is inside it.
DATED = re.compile(
    r"\bowner(?:'s)?(?:[\s#*:>]+(?:ruling|rule|word|[A-Z]\d+))?,?[\s#*:>]+(?:\d{1,2} )?"
    r"(?:20\d\d-\d\d|(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]* 20\d\d)",
    re.IGNORECASE,
)
# Its made-up records are the examples that its own check is tried on.
DATED_EXAMPLES = {"patent-builder/bin/check.py"}
PUBLIC_HOSTS = {"host.docker.internal", "metadata.google.internal"}


class Stop(Exception):
    """Why no pack can be made, one line each."""

    def __init__(self, lines):
        super().__init__("\n".join(lines))
        self.lines = lines


def shipped(source):
    """Every file that goes in, by its path below the skills folder, with any reason to stop."""
    found, stops = {}, []
    for pattern in SHIPPED:
        optional = pattern.endswith("?")
        pattern = pattern.rstrip("?")
        matched = False
        for path in sorted(source.glob(pattern)):
            name = path.relative_to(source).as_posix()
            if NEVER_IN.intersection(name.split("/")[:-1]) or path.suffix == ".pyc" or path.name == ".DS_Store":
                continue
            if path.is_symlink():
                stops.append(f"{name}:0: a link, which could point anywhere")
            elif path.is_file():
                matched = True
                found[name] = path
        if not matched and not optional:
            stops.append(f"{pattern}:0: nothing matches, so a skill would ship without it")
    return found, stops


def stripped(name, text):
    """The lines that ship, each with its number in the source."""
    lines = list(enumerate(text.split("\n"), 1))
    if not (name.startswith("ai-rules/rules/") and name.endswith(".md")):
        return lines
    kept, under = [], None
    for number, line in lines:
        indent = len(line) - len(line.lstrip())
        if under is not None and line.strip() and indent > under:
            continue
        under = None
        match = WITHOUT.match(line)
        if match:
            under = len(match.group(1))
        else:
            kept.append((number, line))
    return kept


def private(line, names):
    """What in this line must not be published, as (kind, words)."""
    for name in names:
        match = name.search(line)
        if match:
            yield "a private name", match.group(0)
    for match in MAIL.finditer(line):
        local, domain = match.group(1), match.group(2).lower()
        if local not in ("git", "noreply") and not MAIL_FREE_DOMAINS.search(domain):
            yield "a mail address", match.group(0)
    for match in HOME.finditer(line):
        if match.group(1).lower() not in NOBODY:
            yield "a home path", match.group(0)
    for pattern in HOSTS:
        for match in pattern.finditer(line):
            if match.group(0).lower() not in PUBLIC_HOSTS:
                yield "a host of somebody's network", match.group(0)


def dated(lines):
    """Where the text quotes or cites the owner with a day, as (line, words)."""
    text = "\n".join(line for _, line in lines)
    for match in DATED.finditer(text):
        yield lines[text.count("\n", 0, match.start())][0], " ".join(match.group(0).split())


def names_in(path):
    """The private names, each as a whole word in any case."""
    words = [line.split("#")[0].strip() for line in path.read_text(encoding="utf-8").splitlines()]
    words = [word for word in words if word]
    if not words:
        raise Stop([f"{path}: holds no name, so nothing would be checked"])
    return [re.compile(rf"(?<![A-Za-z0-9]){re.escape(word)}(?![A-Za-z0-9])", re.IGNORECASE) for word in words]


def too_new(files):
    """The scripts that Python 3.11, the oldest we promise, cannot compile."""
    scripts = [(name, path) for name, path in files.items() if name.endswith(".py")]
    python = shutil.which("python3.11")
    if not python or not scripts:
        if scripts:
            print("note: no python3.11 here, so nobody checked that the scripts compile with it", file=sys.stderr)
        return []
    program = (
        "import sys\n"
        "for name, path in zip(sys.argv[1::2], sys.argv[2::2]):\n"
        "    try: compile(open(path, 'rb').read(), name, 'exec', dont_inherit=True)\n"
        "    except SyntaxError as error: print(f'{name}:{error.lineno}: does not compile with Python 3.11: {error.msg}')\n"
    )
    pairs = [part for name, path in scripts for part in (name, str(path))]
    done = subprocess.run([python, "-I", "-c", program, *pairs], capture_output=True, text=True, timeout=120)
    if done.returncode != 0:
        return [f"python3.11:0: the compile check failed: {done.stderr.strip()[-300:]}"]
    return done.stdout.splitlines()


def gather(source, names):
    """(path, is a program, bytes) for every file, or every reason why not."""
    if not source.is_dir():
        raise Stop([f"{source}: no such folder; give the skills repository with --from"])
    files, stops = shipped(source)
    entries = []
    for name, path in sorted(files.items()):
        data = path.read_bytes()
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            stops.append(f"{name}:0: not UTF-8 text, so it cannot be checked")
            continue
        if "\0" in text:
            stops.append(f"{name}:0: binary, so it cannot be checked")
            continue
        lines = stripped(name, text.replace("\r\n", "\n"))
        if name in REWRITTEN:
            old, new = REWRITTEN[name]
            lines = [(number, line.replace(old, new)) for number, line in lines]
        for number, line in [(0, name), *lines]:
            stops.extend(f"{name}:{number}: {kind}: {words}" for kind, words in private(line, names))
        if name not in DATED_EXAMPLES:
            stops.extend(f"{name}:{number}: a dated word of the owner: {words}" for number, words in dated(lines))
        is_program = data.startswith(b"#!")
        entries.append((name, is_program, "\n".join(line for _, line in lines).encode("utf-8")))
    stops.extend(too_new(files))
    if stops:
        raise Stop(stops)
    return entries


def payload_of(entries):
    return b"".join(
        f"{'x' if is_program else '-'} {len(data)} {name}\n".encode() + data for name, is_program, data in entries
    )


def list_of(entries):
    version = hashlib.sha256(payload_of(entries)).hexdigest()[:16]
    rows = [f"# pack {version}, {len(entries)} files; made by rust/bench/skills.py, not edited by hand"]
    rows += [f"{name}\t{len(data)}\t{hashlib.sha256(data).hexdigest()[:16]}" for name, _, data in entries]
    return "\n".join(rows) + "\n"


def write(out, entries):
    out.mkdir(parents=True, exist_ok=True)
    pack = MAGIC + zlib.compress(payload_of(entries), 9)
    for name, data in ((BIN, pack), (LIST, list_of(entries).encode())):
        new = out / (name + ".new")
        new.write_bytes(data)
        new.replace(out / name)
    return len(pack)


def differs(out, entries):
    """Why the committed pack is not this one. The bytes of two zlibs may differ, so what is in them is compared."""
    try:
        pack = (out / BIN).read_bytes()
        listed = (out / LIST).read_text(encoding="utf-8")
        if not pack.startswith(MAGIC):
            return f"{BIN} is not a pack"
        inside = zlib.decompress(pack[len(MAGIC) :])
    except (OSError, zlib.error, UnicodeDecodeError) as error:
        return f"the committed pack cannot be read: {error}"
    if inside == payload_of(entries) and listed == list_of(entries):
        return None
    now = dict(line.split("\t", 1) for line in list_of(entries).splitlines()[1:])
    then = dict(line.split("\t", 1) for line in listed.splitlines()[1:] if "\t" in line)
    changed = sorted(name for name in now.keys() | then.keys() if now.get(name) != then.get(name))
    return "the committed pack is old: " + (", ".join(changed[:20]) or "its bytes differ from its list")


def self_test():
    failed = []

    def expect(what, held):
        if not held:
            failed.append(what)

    with tempfile.TemporaryDirectory() as scratch:
        source, out = Path(scratch) / "skills", Path(scratch) / "out"

        def put(name, text):
            path = source / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

        for pattern in SHIPPED:
            if not pattern.endswith("?"):
                name = pattern.replace("**/", "deep/").replace("*", "a")
                put(name, "plain\n")
        rules = "ai-rules/rules/a.md"
        put(rules, "# T\n\n1.1 Keep it.\n  Why: zebra said so.\n    and more of it\n  Held by: a hook.\n\n1.2 Next.\n")
        put("plan/tests/t.md", "zebra")
        put("patent-builder/POSITION.md", "zebra")
        put("patent-builder/SKILL.md", "Read [`POSITION.md`](POSITION.md) first.\n")
        names = Path(scratch) / "names"
        names.write_text("# people\nzebra\n", encoding="utf-8")
        words = names_in(names)

        entries = gather(source, words)
        inside = {name: data.decode() for name, _, data in entries}
        expect("rules lose why and held by", inside[rules] == "# T\n\n1.1 Keep it.\n\n1.2 Next.\n")
        expect("tests and the position page stay home", not any("tests" in n or "POSITION" in n for n in inside))
        expect("the missing page is said", "none ships with cdeck" in inside["patent-builder/SKILL.md"])

        size = write(out, entries)
        expect("a pack is small and whole", size > len(MAGIC) and differs(out, entries) is None)
        put("plan/SKILL.md", "changed\n")
        expect("an old pack is named", "plan/SKILL.md" in (differs(out, gather(source, words)) or ""))

        bad = (
            "ask Zebra.\nmail a@corp.io\nat /Users/pat/x\non box.lan now\nip 192.168.1.9\nssh pc.local\nbox-2.local\n"
        )
        put("plan/template.md", bad)
        try:
            gather(source, words)
            expect("private text stops the pack", False)
        except Stop as stop:
            lines = sorted({int(line.split(":")[1]) for line in stop.lines if line.startswith("plan/template.md")})
            expect(f"each private line is named: {stop.lines}", lines == [1, 2, 3, 4, 5, 6, 7])
        put("plan/template.md", "one\n(owner\n  # 2026-10-31)\nOwner, 3 Dec 2026: no\nowner ruling 2026-10-17\n")
        try:
            gather(source, words)
            expect("a dated word of the owner stops the pack", False)
        except Stop as stop:
            lines = sorted(int(line.split(":")[1]) for line in stop.lines)
            expect(f"each dated word is named: {stop.lines}", lines == [2, 4, 5])
        fine = (
            "the owner says so; 3 Dec 2026 is a date; for the owner and counsel, written 2026-12-16\n"
            "git@github.com x@example.com /Users/me/x threading.local() settings.local.json\n"
            "host.docker.internal 100.64.0.0/10 zebras 127.0.0.1\n"
        )
        put("plan/template.md", fine)
        expect("public text passes", len(gather(source, words)) == len(entries))
        (source / "plan/considerations.md").unlink()
        try:
            gather(source, words)
            expect("a missing file stops the pack", False)
        except Stop as stop:
            expect("the missing file is named", "plan/considerations.md" in str(stop))

    for what in failed:
        print(f"FAILED: {what}")
    print("self-test: " + ("failed" if failed else "ok"))
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--from", dest="source", type=Path, default=SOURCE, help="the skills repository")
    parser.add_argument("--names", type=Path, help="private names, one a line")
    parser.add_argument("--out", type=Path, default=ASSETS, help="where the pack and its list are")
    parser.add_argument("--check", action="store_true", help="exit 1 when the committed pack is old")
    parser.add_argument("--self-test", action="store_true", help="run the rules on a made-up folder")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    # A check publishes nothing, so it can run without the names that only one person has.
    if not args.names and not args.check:
        print("give --names FILE: a pack made without the private names is not checked", file=sys.stderr)
        return 2
    try:
        entries = gather(args.source, names_in(args.names) if args.names else [])
    except Stop as stop:
        print(f"{stop}\n{len(stop.lines)} reasons to stop; nothing was written", file=sys.stderr)
        return 1
    except OSError as error:
        print(f"cannot read: {error}", file=sys.stderr)
        return 1
    if args.check:
        why = differs(args.out, entries)
        print(why or "the pack is current")
        return 1 if why else 0
    size = write(args.out, entries)
    print(f"{len(entries)} files, {len(payload_of(entries))} bytes, packed {size} bytes, in {args.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
