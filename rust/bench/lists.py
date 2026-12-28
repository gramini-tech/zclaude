#!/usr/bin/env python3
"""How a model uses its list, counted from cdeck's own logs.

    python3 rust/bench/lists.py LOG.jsonl [SESSION_DIR ...]
    python3 rust/bench/lists.py --self-test

One row a log, then all of them together:

  replies       replies of the model
  list only     replies whose every call is `list`: each reads the conversation again for the list alone (at most 1%)
  calls         calls of `list`, and how many of them were refused, also in part (at most 5%)
  items         items that were listed at home, with how many quote the person's words and how many name a command as check
  verified      of these, verified; `by itself` are those that cdeck closed without a call
  raised        times that more time and effort was given because more was found in an item than anybody knew
  anew          attempts that were begun because what was made was found wanting
  kind changed  items whose kind was set again after their start: the first word was wrong

A log without an item is counted as such. Nothing is asked of a model, and only the files that are named are read.
"""

import json
import sys
from pathlib import Path

LIST_ONLY, REFUSED = 0.01, 0.05
COLUMNS = ("replies", "list_only", "calls", "refused", "items", "words", "commands", "verified", "by_itself", "kind_changed", "raised", "anew")


def events_of(path: Path):
    """Every whole line of a log; the last one of a writer that was killed is left out."""
    path = path / "log.jsonl" if path.is_dir() else path
    with path.open("rb") as file:
        for raw in file:
            if raw.endswith(b"\n"):
                yield json.loads(raw)


def count(events) -> dict:
    counts = dict.fromkeys(COLUMNS, 0)
    calls, started, closed = set(), set(), {}
    for event in events:
        kind = event["event"]
        if kind == "replied":
            counts["replies"] += 1
            used = [part for part in event["parts"] if part.get("type") == "tool_use"]
            ours = [part["id"] for part in used if part["name"] == "list"]
            calls.update(ours)
            counts["calls"] += len(ours)
            counts["list_only"] += bool(ours) and len(ours) == len(used)
        elif kind == "ran" and event["call"] in calls:
            counts["refused"] += event["how"] != "ok"
        elif kind == "listed" and "/" not in event["item"]:
            listed(event, counts, started, closed)
    counts["verified"] = len(closed)
    counts["by_itself"] = sum(closed.values())
    return counts


def listed(event: dict, counts: dict, started: set, closed: dict) -> None:
    """One change of an item of this session's own."""
    item, change = event["item"], event["change"]
    does = change["do"]
    if does == "add":
        counts["items"] += 1
        counts["words"] += bool(change.get("words"))
        counts["commands"] += isinstance(change.get("check"), dict) and "run" in change["check"]
    elif does == "start":
        started.add(item)
    elif does == "set":
        counts["raised"] += change.get("more") is not None
        counts["anew"] += change.get("attempt") is not None
        counts["kind_changed"] += item in started and change.get("kind") is not None
    elif does == "close" or (does == "verify" and change["ok"]):
        closed[item] = (event.get("by") or {}).get("is") == "harness"
    elif does == "verify":
        closed.pop(item, None)


def share(part: int, whole: int) -> float:
    return part / whole if whole else 0.0


def table(rows: list[tuple[str, dict]]) -> str:
    lines = [("log", *(name.replace("_", " ") for name in COLUMNS))]
    lines += [(name, *(str(counts[key]) for key in COLUMNS)) for name, counts in rows]
    widths = [max(len(line[at]) for line in lines) for at in range(len(lines[0]))]
    return "\n".join("  ".join(cell.rjust(width) for cell, width in zip(line, widths, strict=True)) for line in lines)


def verdict(total: dict, empty: int, logs: int) -> list[str]:
    alone, refused = share(total["list_only"], total["replies"]), share(total["refused"], total["calls"])
    word = lambda value, most: "within" if value <= most else "OVER"
    return [
        f"replies for the list alone: {alone:.1%}, {word(alone, LIST_ONLY)} the {LIST_ONLY:.0%} that they may be",
        f"list calls refused: {refused:.1%}, {word(refused, REFUSED)} the {REFUSED:.0%} that they may be",
        f"logs without an item: {empty} of {logs}",
    ]


def self_test() -> int:
    def replied(*names: str) -> dict:
        parts = [{"type": "tool_use", "id": f"c{at}", "name": name} for at, name in enumerate(names)]
        return {"event": "replied", "parts": parts}

    def change(item: str, does: str, by: str | None = None, **fields) -> dict:
        author = {"by": {"is": by}} if by else {}
        return {"event": "listed", "item": item, "change": {"do": does, **fields}, **author}

    log = [
        replied("list"),
        change("i1", "add", words="make it", check={"run": "true"}),
        change("i2", "add", check="look"),
        change("a/i1", "add"),
        {"event": "ran", "call": "c0", "how": {"failed": {"exit": None}}},
        change("i1", "set", kind="testing"),
        change("i1", "start", by="harness"),
        change("i1", "set", kind="debugging"),
        change("i1", "set", effort="high", more="two grammars"),
        change("i1", "set", by="harness", effort="high", attempt=2),
        replied("list", "edit"),
        change("i1", "verify", by="harness", ok=True),
        change("i2", "verify", ok=True),
        change("i2", "verify", ok=False),
        replied(),
    ]
    wanted = dict(zip(COLUMNS, (3, 1, 2, 1, 2, 1, 1, 1, 1, 1, 1, 1), strict=True))
    got = count(log)
    assert got == wanted, got
    assert "OVER" in verdict(got, 0, 1)[0]
    assert count([]) == dict.fromkeys(COLUMNS, 0)
    print("lists.py counts what it says")
    return 0


def main(args: list[str]) -> int:
    if args == ["--self-test"]:
        return self_test()
    if not args or args[0].startswith("-"):
        print(__doc__)
        return 2
    rows = [(Path(arg).name[:12], count(events_of(Path(arg)))) for arg in args]
    total = {key: sum(counts[key] for _, counts in rows) for key in COLUMNS}
    print(table([*rows, ("all", total)]))
    print("\n".join(verdict(total, sum(counts["items"] == 0 for _, counts in rows), len(rows))))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
