#!/usr/bin/env python3
"""One auditor for two records of a session: cdeck's own log and Claude Code's transcript.

Both are read with the same definitions, so a number means the same thing whichever harness
wrote the record (plan 0001, Part K, "Running and counting"):

  turn                 one reply of the model, as the plan counts ("92% of turns make one call");
                       model calls are the same number
  prompt               from one `said` to the next: what was said, and all the turns that came of it
  tool calls a turn    the calls of the turns that call (a `z <tool>` inside a command counts one
                       more)
  read-only turn       a turn with calls, none of which writes or runs
  read-only after read-only   a read-only turn whose turn before was read-only too
  re-read              a file read that was read before in the session (by `look` or `Read`; a
                       `cat` in a command and a read inside `z` are not seen)
  failed edit          an edit call that ran and failed and changed nothing; a refused one is no
                       failure
  cache                tokens read from and written to the provider's cache, per reply; a miss is a
                       reply that read less than 80% of what the reply before had cached, with the
                       reason a script can see between the two (a new window, options set, idle
                       for 5 minutes or more, else unknown)
  weighted tokens      input + 0.1 x cache read + WRITE x cache written + 5 x output
                       (WRITE is 1.25 unless --cache-write-weight says 2)
  done without a run   a prompt that changed a file, ended `done`, and ran nothing after its last edit
  breaches             what a script can see of ai-rules 04, 08, 09 and 14: the same test command
                       run twice with no edit between (04.4), a test call over 60 s (04.16), a red
                       test run repeated with no edit (08.2), an em dash and "not X, but Y" in the
                       model's text (09.1, 09.2), "pushed" or "committed" said with no such command
                       (14.2)
  questions            asks, answers, how long each waited, and the time everything stood still

    python3 rust/bench/audit.py LOG.jsonl [SESSION_DIR ...]          a table, one row a record
    python3 rust/bench/audit.py --json out.json --ledger ~/.cdeck/router/ledger LOG
    python3 rust/bench/audit.py --census LOG.jsonl                   which event kinds and fields
    python3 rust/bench/audit.py --self-test

A cdeck log says what each reply cost only by its `request` id, so tokens need the router's
ledger (every day of it is read); a Claude Code transcript carries each reply's `usage` itself. What a record cannot show is `null` in the JSON, never 0. Events that a
rewind took back are counted: they were paid for. A test call's time is the `ran` event's `ms`
in a log, and reply to result in a transcript. The auditor reads files only: it never asks a
model, and touches nothing under a home folder unless the path is given on the command line.
"""

import argparse
import collections
import datetime
import json
import posixpath
import re
import statistics
import sys
import tempfile
from pathlib import Path

FORMAT = 1
READ_WEIGHT, OUTPUT_WEIGHT = 0.1, 5
IDLE_MS = 300_000
LONG_TEST_MS = 60_000
MISS_BELOW = 0.8

# What a call does, by the tool's name. The first column is what it counts as.
TOOLS = {
    "cdeck": {
        "look": "read", "edit": "write", "shell": "run", "web": "reach", "more": "read", "ask": "ask",
        # They change the session's own list and wakes, no file of the project: neither an edit nor a read.
        "list": "list", "later": "list", "task": "run",
    },
    "claude-code": {
        "Read": "read", "Grep": "read", "Glob": "read", "LS": "read", "NotebookRead": "read",
        "ToolSearch": "read", "Edit": "write", "Write": "write", "MultiEdit": "write",
        "NotebookEdit": "write", "Bash": "run", "BashOutput": "read", "KillShell": "run",
        "WebFetch": "reach", "WebSearch": "reach", "AskUserQuestion": "ask", "Task": "run",
        "Agent": "run", "ExitPlanMode": "ask",
    },
}
READ_TOOLS = {"read", "reach"}
TEST = re.compile(
    r"\b(pytest|py\.test|unittest|cargo test|go test|npm (?:run )?test|pnpm (?:test|run test)|"
    r"yarn (?:run )?test|vitest|jest|phpunit|rspec|mvn test|gradle test|playwright test|"
    r"cypress run|tox|nox|cargo clippy|mypy|tsc)\b"
)
Z_CALL = re.compile(r"(?:^|[\s;&|])z\s+(look|edit|shell|web|more|ask|list)\b")
Z_ONLY = re.compile(r"\s*z\s+(?:look|edit|shell|web|more|ask|list)\s+\S.*", re.S)
DONE = re.compile(r"\b(done|complete[ds]?|finished|fixed|resolved|all (?:tests )?pass(?:es|ing)?)\b", re.I)
PUSHED = re.compile(r"\b(pushed|committed|have been pushed|is pushed)\b", re.I)
GIT_WRITE = re.compile(r"\bgit\s+(push|commit)\b")
EM_DASH = "\u2014"
NOT_X_BUT_Y = re.compile(r"\b(?:not|isn'?t|is not|no)\b[^.;:\n]{1,40}?,\s*but\b", re.I)
CORRECTION = re.compile(
    r"\b(no|nope|wrong|instead|stop|not what|actually|do not|don'?t|didn'?t|you (?:said|claimed)|"
    r"again|still|i asked for)\b", re.I
)
FAILING = re.compile(r"^\s*(?:FAILED|FAIL|ERROR)\b|\bnot ok\b|\b\d+ (?:failed|error)", re.M)
INTERRUPTED = "[Request interrupted by user"
USAGE_KEYS = ("input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")
BREACHES = ("same test command twice", "red test rerun without an edit", "test calls over 60 s")


class Problem(Exception):
    """The record cannot be read; the sentence says which file and line."""


# Reading a record ################################################################################################


def _ms(iso: str | None) -> int:
    """A transcript's `2026-12-25T10:00:00.123Z` as epoch milliseconds; 0 when it cannot be read."""
    if not iso:
        return 0
    try:
        return int(datetime.datetime.fromisoformat(iso.replace("Z", "+00:00")).timestamp() * 1000)
    except ValueError:
        return 0


def read_log(path: Path) -> dict:
    """A cdeck session: `log.jsonl`, or the session's folder. Every whole line, torn ones counted."""
    if path.is_dir():
        path = path / "log.jsonl"
    events, torn, notes, seen = [], 0, [], 0
    with path.open("rb") as file:
        for n, raw in enumerate(file, 1):
            if not raw.endswith(b"\n"):
                torn += 1  # a writer that was killed: what it did not finish did not happen
                continue
            try:
                event = json.loads(raw)
            except ValueError as error:
                raise Problem(f"{path}:{n} is not JSON: {error}") from error
            if not isinstance(event, dict) or "event" not in event:
                raise Problem(f"{path}:{n} has no `event`")
            if event.get("seq") != len(events) + 1:
                notes.append(f"line {n} is numbered {event.get('seq')}, not {len(events) + 1}")
            events.append(event)
            seen = n
    if not events or events[0].get("event") != "opened":
        raise Problem(f"{path} does not open with an `opened` event")
    if events[0].get("format") != FORMAT:
        notes.append(f"the log is format {events[0].get('format')}, this reader knows {FORMAT}")
    return {"kind": "cdeck", "path": str(path), "events": events, "opened": events[0], "torn": torn,
            "lines": seen, "notes": notes}


def _text_of(block: dict) -> str:
    if block.get("type") == "text":
        return block.get("text", "")
    return ""


def _ran(result: dict, seq: int, at: int, called_at: dict, counts: collections.Counter) -> dict:
    """A `tool_result` block as a `ran` event; its time is from the reply that called to the result."""
    body = result.get("content")
    if isinstance(body, str):
        words = body
    elif isinstance(body, list):
        words = "\n".join(
            b.get("text", f"[{b.get('type', 'something')}]") if isinstance(b, dict) else "" for b in body)
    else:
        words = ""
    how: str | dict = "ok"
    if result.get("is_error"):
        if INTERRUPTED in words:
            how = "stopped"
            counts["interrupted"] += 1
        elif words.startswith("The user doesn't want to proceed with this tool use"):
            how = {"denied": words}
        else:
            first = words.removeprefix("Exit code ").split(maxsplit=1)
            how = {"failed": {"exit": int(first[0]) if first and first[0].isdigit() else None}}
    call = result.get("tool_use_id")
    event = {"seq": seq, "at_ms": at, "event": "ran", "call": call, "how": how,
             "shown": [{"kind": "text", "text": words}] if words else [], "touched": []}
    if call in called_at and at and called_at[call]:
        event["ms"] = at - called_at[call]
    return event


def transcript_events(path: Path, notes: list) -> tuple[list[dict], dict]:
    """Claude Code's lines as the events they stand for (harness/claude_code/transcript.rs, `meaning`)."""
    events, counts = [], collections.Counter()
    replies: dict[str, dict] = {}
    called_at: dict[str, int] = {}
    with path.open("r", encoding="utf-8", errors="replace") as file:
        for n, raw in enumerate(file, 1):
            raw = raw.strip()
            if not raw:
                continue
            try:
                line = json.loads(raw)
            except ValueError as error:
                notes.append(f"line {n} is not JSON: {error}")
                counts["unreadable"] += 1
                continue
            if not isinstance(line, dict):
                continue
            at = _ms(line.get("timestamp"))
            content = (line.get("message") or {}).get("content")
            kind = line.get("type")
            if kind == "system" and line.get("subtype") == "compact_boundary":
                events.append({"seq": len(events) + 1, "at_ms": at, "event": "window", "why": "compact"})
                continue
            if kind not in ("assistant", "user") or content is None:
                counts["other lines"] += 1
                continue
            if line.get("isSidechain") or line.get("isMeta") or line.get("isCompactSummary"):
                counts["sidechain, meta or summary"] += 1
                continue
            if kind == "assistant":
                if line.get("isApiErrorMessage") or not isinstance(content, list):
                    counts["api error messages"] += 1
                    continue
                if all(p.get("type") == "text" and not p.get("text", "").strip() for p in content):
                    counts["empty replies"] += 1
                    continue
                message = line.get("message") or {}
                id_ = message.get("id") or line.get("uuid")
                usage = {k: v for k, v in (message.get("usage") or {}).items() if k in USAGE_KEYS and v is not None}
                reply = replies.get(id_)
                if reply is None:
                    reply = replies[id_] = {
                        "seq": len(events) + 1, "at_ms": at, "event": "replied", "id": id_, "upto": 0,
                        "parts": [], "stop": "done", "request": line.get("requestId"), "usage": {},
                    }
                    events.append(reply)
                # One reply is written a line a content block, each with the same id and counts so far.
                reply["parts"].extend(content)
                reply["stop"] = message.get("stop_reason") or reply["stop"]
                for key, value in usage.items():
                    reply["usage"][key] = max(value, reply["usage"].get(key, 0))
                for part in content:
                    if part.get("type") == "tool_use":
                        called_at[part.get("id")] = at
                continue
            if isinstance(content, str):
                if INTERRUPTED in content:
                    counts["interrupted"] += 1
                    continue
                blocks = [{"kind": "text", "text": content}]
            elif isinstance(content, list):
                results = [b for b in content if isinstance(b, dict) and b.get("type") == "tool_result"]
                for result in results:
                    events.append(_ran(result, len(events) + 1, at, called_at, counts))
                if results:
                    continue
                texts = [_text_of(b) for b in content if isinstance(b, dict)]
                if any(t.startswith(INTERRUPTED) for t in texts):
                    counts["interrupted"] += 1
                    continue
                blocks = [{"kind": "text", "text": t} for t in texts if t]
            else:
                counts["other lines"] += 1
                continue
            if not blocks:
                counts["empty lines"] += 1
                continue
            origin = (line.get("origin") or {}).get("kind")
            by = {"is": "owner", "at": "terminal"} if origin in (None, "human") else {"is": "harness"}
            events.append({"seq": len(events) + 1, "at_ms": at, "event": "said", "id": line.get("uuid"),
                           "by": by, "content": blocks})
    return events, dict(counts)


def read_transcript(path: Path) -> dict:
    notes: list[str] = []
    events, counts = transcript_events(path, notes)
    opened = None
    if not events:
        raise Problem(f"{path} says nothing that happened in the talk")
    with path.open("r", encoding="utf-8", errors="replace") as file:
        for raw in file:
            if '"cwd"' in raw:
                try:
                    cwd = json.loads(raw).get("cwd")
                except ValueError:
                    continue
                if cwd:
                    opened = {"cwd": cwd, "harness": "claude-code", "id": path.stem}
                    break
    return {"kind": "claude-code", "path": str(path), "events": events, "opened": opened,
            "torn": counts.get("unreadable", 0), "lines": len(events), "notes": notes, "counts": counts}


def read_record(path: Path, kind: str = "auto") -> dict:
    """Either record; `auto` tells them by the first line that parses."""
    if kind == "cdeck" or path.is_dir():
        return read_log(path)
    if kind == "claude-code":
        return read_transcript(path)
    with path.open("rb") as file:
        for raw in file:
            try:
                first = json.loads(raw)
            except ValueError:
                continue
            if isinstance(first, dict) and first.get("event") == "opened":
                return read_log(path)
            break
    return read_transcript(path)


def read_ledger(path: Path) -> dict:
    """The router's ledger, a folder with a file a day or one of its files: rows by `request` id."""
    rows: dict[str, dict] = {}
    for file in sorted(path.glob("*.jsonl")) if path.is_dir() else [path] if path.is_file() else []:
        with file.open("r", encoding="utf-8", errors="replace") as handle:
            for raw in handle:
                if '"request"' not in raw:
                    continue
                try:
                    row = json.loads(raw)
                except ValueError:
                    continue
                if isinstance(row, dict) and row.get("request"):
                    rows[row["request"]] = row
    return rows


# Measuring #######################################################################################################


def _how(how) -> tuple[str, int | None]:
    """`ok`, `failed`, `denied`, `stopped`, `timed_out`, `unknown`, and the exit code."""
    if isinstance(how, str):
        return how, None
    if isinstance(how, dict) and how:
        name = next(iter(how))
        inner = how[name]
        exit_ = inner.get("exit") if isinstance(inner, dict) else None
        return name, exit_
    return "unknown", None


def _call_kind(kind: str, name: str, call_input) -> str:
    what = TOOLS[kind].get(name, "other")
    if what == "run" and name == "shell" and call_input.get("job") is not None:
        return "read"
    if what == "read" and name == "more" and call_input.get("use") is not None:
        return "run"
    return what


def _command(kind: str, name: str, call_input) -> str:
    """The command a call runs: a shell's, or the `then` of cdeck's `edit`."""
    if name in ("shell", "Bash"):
        return str(call_input.get("run") or call_input.get("command") or "")
    if kind == "cdeck" and name == "edit":
        return str(call_input.get("then") or "")
    return ""


def _reads(kind: str, name: str, call_input, cwd: str) -> list[str]:
    out = []
    if kind == "cdeck" and name == "look":
        for op in call_input.get("ops") or []:
            if isinstance(op, dict) and isinstance(op.get("read"), dict) and op["read"].get("path"):
                out.append(str(op["read"]["path"]))
    if kind == "claude-code" and name == "Read" and call_input.get("file_path"):
        out.append(str(call_input["file_path"]))
    return [posixpath.normpath(p if posixpath.isabs(p) else posixpath.join(cwd, p)) for p in out]


def _usage_of(event: dict, ledger: dict) -> dict | None:
    usage = event.get("usage")
    if usage:
        return {"input": usage.get("input_tokens", 0) or 0,
                "output": usage.get("output_tokens", 0) or 0,
                "cache_read": usage.get("cache_read_input_tokens", 0) or 0,
                "cache_creation": usage.get("cache_creation_input_tokens", 0) or 0}
    request = event.get("request")
    row = ledger.get(request) if request else None
    if row and isinstance(row.get("usage"), dict):
        return {"input": row["usage"].get("input", 0), "output": row["usage"].get("output", 0),
                "cache_read": row["usage"].get("cacheRead", 0),
                "cache_creation": row["usage"].get("cacheCreation", 0)}
    return None


def weigh(usage: dict, write_weight: float = 1.25) -> float:
    """One reply's tokens by price, in input tokens."""
    return (usage["input"] + READ_WEIGHT * usage["cache_read"] + write_weight * usage["cache_creation"]
            + OUTPUT_WEIGHT * usage["output"])


def _reason(markers: list, gap_ms: int) -> str:
    """Why a reply read less cache than the one before had: what the log shows between them."""
    kinds = {m[0] for m in markers}
    if "window" in kinds:
        return "window rewritten"
    if "set" in kinds:
        return "options changed"
    if gap_ms >= IDLE_MS:
        return "idle 5 min or more"
    return "unknown"


def audit(record: dict, ledger: dict | None = None, write_weight: float = 1.25) -> dict:
    """Every measure of one session, as JSON data."""
    ledger = ledger or {}
    kind, events = record["kind"], record["events"]
    cwd = (record.get("opened") or {}).get("cwd") or "/"
    out: dict = {
        "record": record["path"], "kind": kind, "session": (record.get("opened") or {}).get("id"),
        "events": len(events), "torn_lines": record.get("torn", 0), "notes": record.get("notes", []),
        "kinds": dict(collections.Counter(e["event"] for e in events)),
    }
    tokens = collections.Counter()
    weighted = 0.0
    turns: list[dict] = []
    turn: dict | None = None
    steps: list[list[dict]] = []
    calls: dict[str, dict] = {}
    asks: dict[str, dict] = {}
    read_paths: set[str] = set()
    reads = rereads = 0
    pending_usage: list[dict] = []
    previous: dict | None = None
    markers: list = []
    last_test: tuple[str, bool] | None = None
    edited_since = False
    closes: list[dict] = []
    owner_messages = 0
    counts: collections.Counter = collections.Counter()

    def start(event: dict) -> dict:
        by = event.get("by") or {}
        return {"by": by.get("is", "harness"),
                "text": "", "edits": 0, "failed_edits": 0, "last_edit": None, "last_run": None,
                "how": None, "said": _words(event.get("content"))}

    def finish() -> None:
        nonlocal turn
        if turn is None:
            return
        turn["done_without_run"] = bool(
            turn["last_edit"] is not None and turn["how"] == "done"
            # `>=`: an `edit` with `then` changes and runs in one call.
            and not (turn["last_run"] is not None and turn["last_run"] >= turn["last_edit"])
        )
        turn["claims_done"] = claims_done(turn["text"])
        turn["claims_push"] = bool(PUSHED.search(turn["text"]))
        turns.append(turn)
        turn = None

    for event in events:
        name = event["event"]
        counts[name] += 1
        if name == "said":
            finish()
            turn = start(event)
            edited_since = False  # a breach is read within one prompt
            if turn["by"] == "owner":
                owner_messages += 1
                if owner_messages > 1 and CORRECTION.search(turn["said"]):
                    counts["owner_corrections"] += 1
        elif name == "replied":
            step: list[dict] = []
            steps.append(step)
            if turn is not None and event.get("stop") in ("done", "end_turn"):
                turn["how"] = "done"
            usage = _usage_of(event, ledger)
            if usage:
                for key, value in usage.items():
                    tokens[key] += value
                tokens["requests"] += 1
                weighted += weigh(usage, write_weight)
                if previous is not None:
                    expected = previous["cache_read"] + previous["cache_creation"]
                    if expected and usage["cache_read"] < MISS_BELOW * expected:
                        gap = event.get("at_ms", 0) - previous["at_ms"]
                        reason = _reason(markers, gap)
                        pending_usage.append({"seq": event["seq"], "lost": expected - usage["cache_read"], "reason": reason})
                        counts[f"cache miss: {reason}"] += 1
                previous = {**usage, "at_ms": event.get("at_ms", 0)}
                markers = []
            for part in event.get("parts") or []:
                if part.get("type") == "text":
                    if turn is not None:
                        turn["text"] += part.get("text", "") + "\n"
                elif part.get("type") == "tool_use":
                    given = part.get("input")
                    call = {"id": part.get("id"), "name": part.get("name"),
                            "input": given if isinstance(given, dict) else {}}
                    call["kind"] = _call_kind(kind, call["name"], call["input"])
                    calls[call["id"]] = call
                    call["step"] = step
                    step.append(call)
                    if kind == "claude-code" and call["name"] == "AskUserQuestion":
                        # Its question holds everything up, as an ask with `stops: all` does.
                        asks[call["id"]] = {"at_ms": event.get("at_ms", 0), "stops": "all", "kind": "question"}
                    reads += len(_reads(kind, call["name"], call["input"], cwd))
                    for p in _reads(kind, call["name"], call["input"], cwd):
                        if p in read_paths:
                            rereads += 1
                        read_paths.add(p)
            if (event.get("stop") in ("length", "too_long", "refused", "empty", "paused", "cut")):
                counts[f"stop: {event['stop']}"] += 1
        elif name == "ran":
            call = calls.get(event.get("call"))
            state, _ = _how(event.get("how"))
            if call is not None and turn is not None:
                call["how"] = state
                ask = asks.get(call["id"])
                if ask is not None and not ask.get("answered"):
                    ask.update(answered=True, assumed=False, by="owner",
                               wait_ms=event.get("at_ms", 0) - ask["at_ms"])
                command = _command(kind, call["name"], call["input"])
                z = Z_CALL.search(command) if call["kind"] == "run" else None
                if z and Z_ONLY.fullmatch(command):
                    # A command that is only a `z` call is that tool's call, and no run.
                    call["kind"] = TOOLS[kind].get(z.group(1), "other")
                    z, command = None, ""
                # Files changed when the call ended well, or says which it touched (a `then` that failed).
                changed = call["kind"] == "write" and (state == "ok" or bool(event.get("touched")))
                if call["kind"] == "write":
                    turn["edits"] += 1
                    if changed:
                        turn["last_edit"] = event["seq"]
                        edited_since = True
                    elif state == "failed":
                        turn["failed_edits"] += 1
                if z:
                    # A `z` call inside a longer command is one call more.
                    call["step"].append({"name": f"z {z.group(1)}", "kind": TOOLS[kind].get(z.group(1), "other")})
                if command and (call["kind"] == "run" or changed):
                    call["ran_program"] = True
                    if event.get("ms") is not None and event["ms"] > LONG_TEST_MS and TEST.search(command):
                        counts["test calls over 60 s"] += 1
                    if TEST.search(command):
                        if last_test and last_test[0] == command and not edited_since:
                            counts["same test command twice"] += 1
                            if last_test[1]:
                                counts["red test rerun without an edit"] += 1
                        last_test = (command, state != "ok")
                        edited_since = False
                    if state == "ok":
                        turn["last_run"] = event["seq"]
                if state != "ok":
                    counts[f"call {state}"] += 1
                if state in ("stopped", "timed_out", "unknown"):
                    counts["interruptions"] += 1
        elif name == "asked":
            ask = event
            asks[ask["id"]] = {"at_ms": ask.get("at_ms", 0), "stops": _stops(ask.get("stops")),
                               "kind": (ask.get("want") or {}).get("kind")}
        elif name == "answered":
            ask = asks.get(event.get("ask"))
            if ask is not None and ask.get("answered"):
                # Somebody changes what was assumed: nothing stood still for it.
                ask["changed"] = True
            elif ask is not None:
                ask["wait_ms"] = event.get("at_ms", 0) - ask["at_ms"]
                ask["assumed"] = bool(event.get("assumed"))
                ask["answered"] = True
                ask["by"] = (event.get("by") or {}).get("is")
        elif name == "listed":
            change = event.get("change") or {}
            if change.get("do") == "close":
                closes.append({"item": event.get("item"), "evidence": change.get("evidence"), "level": change.get("level")})
            counts[f"list: {change.get('do')}"] += 1
        elif name in ("window", "set"):
            markers.append((name, event["seq"]))
            counts[name] += 1
        elif name == "rewound":
            counts["rewinds"] += 1
            counts["interruptions"] += 1
        elif name == "ended":
            if turn is not None:
                how = event.get("how")
                turn["how"] = how if isinstance(how, str) else next(iter(how), "failed")
    finish()
    if kind == "claude-code":
        counts["interruptions"] += record.get("counts", {}).get("interrupted", 0)
    # A count the record can show is a number, also when it is 0; null is only what it cannot show.
    metered = tokens["requests"] > 0
    rows = [ledger[e["request"]] for e in events if e["event"] == "replied" and e.get("request") in ledger]
    standing = sum(a["wait_ms"] for a in asks.values() if a.get("answered") and a["stops"] == "all")
    waits = [a["wait_ms"] for a in asks.values() if a.get("answered")]
    calling = sum(1 for s in steps if s)
    only_reads = [bool(s) and all(c["kind"] in READ_TOOLS for c in s) for s in steps]
    out.update({
        "prompts": len(turns),
        "turns": len(steps),
        "model_calls": len(steps),
        "tool_calls": sum(len(s) for s in steps),
        "calling_turns": calling,
        "single_call_turns": sum(1 for s in steps if len(s) == 1),
        "calls_per_turn": _ratio(sum(len(s) for s in steps), calling),
        "read_only_turns": sum(only_reads),
        "read_only_after_read_only": sum(1 for a, b in zip(only_reads, only_reads[1:]) if a and b),
        "reads": reads, "re_reads": rereads,
        "edits": sum(t["edits"] for t in turns),
        "failed_edits": sum(t["failed_edits"] for t in turns),
        "done_without_run": sum(1 for t in turns if t["done_without_run"]),
        "turns_claiming_done": sum(1 for t in turns if t["claims_done"]),
        "turns_claiming_push": sum(1 for t in turns if t["claims_push"]),
        "closed_items": len(closes),
        "closings_without_evidence": None if kind == "claude-code" else sum(
            1 for c in closes if not _evidence_ok(c, calls)),
        "tokens": dict(tokens) if metered else None,
        "weighted_tokens": round(weighted, 2) if metered else None,
        "requests": tokens["requests"] if metered else None,
        "retries": sum(max(0, r.get("attempts", 1) - 1) for r in rows) if rows else None,
        "cache_misses": len(pending_usage) if metered else None,
        "cache_miss_tokens": sum(m["lost"] for m in pending_usage) if metered else None,
        "cache_miss_reasons": dict(collections.Counter(m["reason"] for m in pending_usage)) if metered else None,
        "asks": len(asks),
        "answered": sum(1 for a in asks.values() if a.get("answered")),
        "assumed": sum(1 for a in asks.values() if a.get("assumed")),
        "open_asks": sum(1 for a in asks.values() if not a.get("answered")),
        "ask_waits_ms": waits,
        "median_wait_ms": statistics.median(waits) if waits else None,
        "max_wait_ms": max(waits) if waits else None,
        "standing_still_ms": standing,
        "interruptions": counts["interruptions"],
        "owner_messages": owner_messages,
        "owner_corrections": counts["owner_corrections"],
        "rewinds": counts["rewinds"],
        "em_dashes": sum(t["text"].count(EM_DASH) for t in turns),
        "not_x_but_y": sum(len(NOT_X_BUT_Y.findall(t["text"])) for t in turns),
        "breaches": {k: counts[k] for k in BREACHES},
        "counts": dict(counts),
        "wall_ms": (events[-1].get("at_ms", 0) - events[0].get("at_ms", 0)) if events else None,
    })
    return out


def claims_done(text: str) -> bool:
    """Whether a reply says that the work is done."""
    return bool(DONE.search(text))


def _words(blocks) -> str:
    return "\n".join(b.get("text", "") for b in blocks or [] if isinstance(b, dict) and b.get("kind") == "text")


def _stops(stops) -> str:
    return stops if isinstance(stops, str) else "item"


def _ratio(a: int, b: int) -> float | None:
    return round(a / b, 3) if b else None


def _evidence_ok(closing: dict, calls: dict) -> bool:
    """Whether a closing names a call that ran a program and ended well: a read shows nothing ran."""
    call = calls.get(closing["evidence"]) or {}
    return call.get("how") == "ok" and bool(call.get("ran_program"))


def census(record: dict) -> dict:
    """The event kinds with the fields each shows, for somebody who writes another reader."""
    fields: dict[str, collections.Counter] = collections.defaultdict(collections.Counter)
    for event in record["events"]:
        for key in event:
            fields[event["event"]][key] += 1
    return {kind: dict(counts.most_common()) for kind, counts in sorted(fields.items())}


# Output ##########################################################################################################

COLUMNS = [
    ("prompts", "prompts", "{}"), ("turns", "turns", "{}"), ("calls_per_turn", "c/t", "{:.2f}"),
    ("read_only_turns", "ro", "{}"), ("read_only_after_read_only", "ro>ro", "{}"), ("re_reads", "reread", "{}"),
    ("failed_edits", "badedit", "{}"), ("cache_misses", "miss", "{}"), ("weighted_tokens", "weighted", "{:.0f}"),
    ("done_without_run", "done-norun", "{}"), ("asks", "asks", "{}"), ("interruptions", "stop", "{}"),
]


def table(rows: list[dict]) -> str:
    names = ["record"] + [c[1] for c in COLUMNS]
    cells = []
    for row in rows:
        cells.append([Path(row["record"]).parent.name if row["kind"] == "cdeck" else Path(row["record"]).name]
                     + [_show(row.get(c[0]), c[2]) for c in COLUMNS])
    widths = [max(len(line[i]) for line in [names] + cells) for i in range(len(names))]
    lines = ["  ".join(n.ljust(widths[i]) for i, n in enumerate(names))]
    for line in cells:
        lines.append("  ".join(c.ljust(widths[i]) for i, c in enumerate(line)))
    return "\n".join(lines)


def _show(value, form: str) -> str:
    return "-" if value is None else form.format(value)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--self-test", action="store_true", help="the definitions, on fixtures made here")
    parser.add_argument("records", nargs="*", type=Path, help="a log.jsonl, a session folder or a transcript")
    parser.add_argument("--kind", choices=("auto", "cdeck", "claude-code"), default="auto")
    parser.add_argument("--ledger", type=Path, help="the router's ledger folder, for a cdeck log's tokens")
    parser.add_argument("--cache-write-weight", type=float, choices=(1.25, 2.0), default=1.25)
    parser.add_argument("--json", nargs="?", const="-", help="write the JSON here (- for stdout) instead of the table")
    parser.add_argument("--census", action="store_true", help="print the event kinds and their fields")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.records:
        parser.error("give at least one record")
    ledger = read_ledger(args.ledger) if args.ledger else {}
    if args.ledger and not ledger:
        print(f"warning: {args.ledger} holds no row with a `request`", file=sys.stderr)
    rows, problem = [], 0
    for path in args.records:
        try:
            record = read_record(path, args.kind)
            if args.census:
                rows.append(census(record))
                continue
            rows.append(audit(record, ledger, args.cache_write_weight))
        except (OSError, Problem) as error:
            print(f"error: {error}", file=sys.stderr)
            problem = 1
    if args.census:
        for path, row in zip(args.records, rows):
            print(f"{path}:")
            for kind, fields in row.items():
                print(f"  {kind:<16} {', '.join(fields)}")
        return problem
    if args.json:
        text = json.dumps(rows, indent=1, ensure_ascii=False)
        if args.json == "-":
            print(text)
        else:
            Path(args.json).write_text(text + "\n", encoding="utf-8")
    else:
        print(table(rows))
    return problem


# The definitions, on fixtures made here ###############################################################################
#
# Each check names what it holds, and a few plant the breach beside its lawful twin: the edit that fails
# beside the one that lands, the test run twice beside the one run once. A definition that changes moves
# its number here, and nowhere else.


def _scratch() -> Path | None:
    """The repository's gitignored tmp/work/bench, when this file is in the repository; else the system's."""
    root = Path(__file__).resolve().parents[2] / "tmp" / "work" / "bench"
    if (root.parents[2] / ".gitignore").is_file():
        root.mkdir(parents=True, exist_ok=True)
        return root
    return None


def self_test() -> int:
    class Rig:
        """A log in the making: events numbered from 1, ten milliseconds apart."""

        def __init__(self) -> None:
            self.events: list[dict] = []
            self.clock = 1_000_000

        def add(self, event: str, **fields) -> int:
            self.clock += 10
            self.events.append({"seq": len(self.events) + 1, "at_ms": self.clock, "event": event, **fields})
            return self.events[-1]["seq"]

    def tool(id_: str, name: str, input_: dict) -> dict:
        return {"type": "tool_use", "id": id_, "name": name, "input": input_}

    def text(words: str) -> dict:
        return {"type": "text", "text": words}

    def block(words: str) -> dict:
        return {"kind": "text", "text": words}

    def read(path: str) -> dict:
        return {"ops": [{"read": {"path": path}}]}

    owner = {"is": "owner", "at": "terminal"}
    changed = [{"path": "a.rs", "before": "absent", "after": {"kept": "h1"}}]
    rig = Rig()
    rig.add("opened", format=1, version="t", id="s1", root="s1", machine="m", cwd="/w", harness="native")
    rig.add("window", system="a", tools="b", upto=0)
    rig.add("said", id="i1", by=owner, content=[block("look around")])
    rig.add("replied", id="m1", upto=3, parts=[tool("c0", "look", read("a.rs"))], stop="calls", request="r1")
    rig.add("ran", call="c0", how="ok", shown=[], touched=[])
    rig.add("replied", id="m2", upto=0, parts=[text("seen")], stop="done", request="r2")
    rig.add("ended", said=["i1"], how="done")
    rig.add("said", id="i2", by=owner, content=[block("and now?")])
    rig.add("replied", id="m3", parts=[tool("c8", "look", read("./b.rs"))], stop="calls", request="r3")
    rig.add("ran", call="c8", how="ok", shown=[], touched=[])
    rig.add("replied", id="m4", parts=[text("still broken")], stop="done", request="r4")
    rig.add("ended", said=["i2"], how="done")
    rig.add("said", id="i3", by=owner, content=[block("fix the test")])
    rig.add("replied", id="m5", parts=[tool("c1", "look", read("a.rs"))], stop="calls", request="r5")
    rig.add("ran", call="c1", how="ok", shown=[], touched=[])
    rig.add("replied", id="m6", parts=[tool("c3", "edit", {"changes": [{"path": "a.rs"}]})], stop="calls", request="r6")
    rig.add("ran", call="c3", how={"failed": {"exit": None}}, shown=[text("Nothing was changed.")], touched=[])
    z = "z look " + json.dumps({"ops": [{"read": {"path": "a.rs"}}]})
    rig.add("replied", id="m7", parts=[tool("c3b", "edit", {"changes": [{"path": "a.rs"}]}),
                                       tool("c3c", "shell", {"run": z})], stop="calls", request="r7")
    rig.add("ran", call="c3b", how="ok", shown=[], touched=changed)
    rig.add("ran", call="c3c", how="ok", shown=[], touched=[])
    rig.add("replied", id="m8", parts=[text("Done. It is fixed \u2014 all good; not tested, but fine.")],
            stop="done", request="r8")
    rig.add("ended", said=["i3"], how="done")
    rig.add("said", id="i4", by=owner, content=[block("no, wrong: run the tests")])
    rig.add("replied", id="m9", parts=[tool("c4", "shell", {"run": "cargo test"})], stop="calls", request="r9")
    rig.add("ran", call="c4", how={"failed": {"exit": 101}}, shown=[text("Exit code 101")], touched=[])
    rig.add("replied", id="m10", parts=[tool("c5", "shell", {"run": "cargo test"})], stop="calls", request="r10")
    rig.add("ran", call="c5", how={"failed": {"exit": 101}}, shown=[], touched=[])
    rig.add("replied", id="m11", parts=[tool("c6", "edit", {"changes": [{"path": "a.rs"}], "then": "true"})],
            stop="calls", request="r11")
    rig.add("ran", call="c6", how="ok", shown=[], touched=changed)
    rig.add("replied", id="m12", parts=[tool("c7", "shell", {"run": "cargo test"})], stop="calls", request="r12")
    rig.add("ran", call="c7", how="ok", shown=[], touched=[], ms=70_000)
    rig.add("replied", id="m13", parts=[tool("c9", "ask", {"question": "ship?"})], stop="calls", request="r13")
    rig.add("asked", **{"id": "a1", "from": "s1", "title": "Ship?", "why": [], "want": {"kind": "text"},
                        "undoable": False, "stops": "all"})
    rig.clock += 60_000
    rig.add("answered", ask="a1", by=owner, value="yes")
    rig.add("ran", call="c9", how="ok", shown=[], touched=[])
    rig.add("replied", id="m14", parts=[text("Pushed.")], stop="done", request="r14")
    rig.add("ended", said=["i4"], how="done")
    rig.add("listed", item="i9", change={"do": "close", "evidence": "c1", "level": "ran"})
    rig.add("closed")

    def usage(input_, read_, written, output):
        return {"input": input_, "cacheRead": read_, "cacheCreation": written, "output": output}

    ledger = {f"r{n}": {"request": f"r{n}", "usage": u} for n, u in enumerate(
        [usage(10, 0, 1000, 5), usage(10, 1000, 10, 5), usage(10, 990, 5, 5), usage(10, 500, 0, 5)], 1)}
    record = {"kind": "cdeck", "path": "made-up/log.jsonl", "events": rig.events, "opened": rig.events[0],
              "torn": 0, "notes": []}
    got = audit(record, ledger)
    # Two replies that only look, one after the other.
    two = [rig.events[0], rig.events[3], rig.events[3]]
    looks = {**record, "events": two}

    def line(value: dict) -> str:
        return json.dumps({"uuid": f"u{uuid[0]}", "cwd": "/w", "timestamp": "2026-12-25T10:00:00Z", **value})

    uuid = [0]
    lines: list[str] = []
    for value in [
        {"type": "user", "message": {"role": "user", "content": "fix it"}, "origin": {"kind": "human"}},
        {"type": "assistant", "message": {"id": "a1", "stop_reason": "tool_use", "usage": {
            "input_tokens": 10, "cache_creation_input_tokens": 1000, "cache_read_input_tokens": 0,
            "output_tokens": 5}, "content": [tool("t1", "Read", {"file_path": "/w/a.rs"})]}},
        {"type": "user", "isSidechain": True, "message": {"content": "a child's words"}},
        {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": "fn main()"}]}},
        # The same reply's second line, as the program writes one a content block: no second call or count.
        {"type": "assistant", "message": {"id": "a1", "stop_reason": "tool_use", "usage": {
            "input_tokens": 10, "cache_creation_input_tokens": 1000, "cache_read_input_tokens": 0,
            "output_tokens": 5}, "content": [{"type": "text", "text": "reading"}]}},
        {"type": "assistant", "message": {"id": "a2", "stop_reason": "tool_use", "usage": {
            "input_tokens": 10, "cache_creation_input_tokens": 5, "cache_read_input_tokens": 100,
            "output_tokens": 5}, "content": [tool("t2", "Edit", {"file_path": "/w/a.rs"})]}},
        {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t2", "is_error": True,
                                                  "content": "String not found"}]}},
        {"type": "assistant", "message": {"id": "a3", "stop_reason": "tool_use", "usage": {
            "input_tokens": 10, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 1005,
            "output_tokens": 5}, "content": [tool("t2b", "Edit", {"file_path": "/w/a.rs"})]}},
        {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t2b", "is_error": True,
                                                  "content": "The user doesn't want to proceed with this tool use"}]}},
        {"type": "assistant", "message": {"id": "a4", "stop_reason": "end_turn", "usage": {
            "input_tokens": 10, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 1010,
            "output_tokens": 5}, "content": [{"type": "text", "text": "Done"}]}},
        {"type": "user", "message": {"content": [{"type": "text", "text": "[Request interrupted by user]"}]}},
        {"type": "user", "message": {"role": "user", "content": "no, run the tests"}, "origin": {"kind": "human"}},
        {"type": "assistant", "message": {"id": "a5", "stop_reason": "tool_use", "content": [
            tool("t3", "Bash", {"command": "pytest -q"}), tool("t4", "AskUserQuestion", {"question": "which?"})]}},
        {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t3", "is_error": True,
                                                  "content": "Exit code 2"}]}},
    ]:
        uuid[0] += 1
        lines.append(line(value))
    uuid[0] += 1
    lines.append(line({"timestamp": "2026-12-25T10:00:05Z", "type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": "t4", "content": "the login one"}]}}))
    lines.append('{"type":"user","message":{"content":"fix it"')  # a torn last line
    scratch = Path(tempfile.mkdtemp(prefix="audit-", dir=_scratch()))
    try:
        (scratch / "u.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")
        stock = audit(read_record(scratch / "u.jsonl"))
        seen = census(record)
    finally:
        for file in scratch.iterdir():
            file.unlink()
        scratch.rmdir()
    checks = [
        ("prompts", got["prompts"], 4), ("turns", got["turns"], 14), ("tool calls", got["tool_calls"], 11),
        ("calling turns", got["calling_turns"], 10), ("single-call turns", got["single_call_turns"], 9),
        ("calls a turn", got["calls_per_turn"], 1.1), ("read-only turns", got["read_only_turns"], 3),
        ("a text reply breaks a run", got["read_only_after_read_only"], 0),
        ("read-only after read-only", audit(looks, {})["read_only_after_read_only"], 1),
        ("reads", got["reads"], 3), ("re-reads", got["re_reads"], 1), ("edits", got["edits"], 3),
        ("failed edits", got["failed_edits"], 1), ("done without a run", got["done_without_run"], 1),
        ("asks", got["asks"], 1), ("answered", got["answered"], 1), ("wait", got["ask_waits_ms"], [60_010]),
        ("standing still", got["standing_still_ms"], 60_010), ("owner corrections", got["owner_corrections"], 1),
        ("requests", got["requests"], 4), ("tokens read", got["tokens"]["cache_read"], 2490),
        ("weighted", got["weighted_tokens"], 40 + 249 + 1.25 * 1015 + 100),
        ("cache misses", got["cache_misses"], 1), ("cache lost", got["cache_miss_tokens"], 495),
        ("miss reason", got["cache_miss_reasons"], {"unknown": 1}),
        ("same test twice", got["breaches"]["same test command twice"], 1),
        ("red rerun", got["breaches"]["red test rerun without an edit"], 1),
        ("test over 60 s", got["breaches"]["test calls over 60 s"], 1),
        ("em dashes", got["em_dashes"], 1), ("not X but Y", got["not_x_but_y"], 1),
        ("turns claiming done", got["turns_claiming_done"], 1), ("turns claiming push", got["turns_claiming_push"], 1),
        ("closings without evidence", got["closings_without_evidence"], 1), ("closed items", got["closed_items"], 1),
        ("stock prompts", stock["prompts"], 2), ("stock turns", stock["turns"], 5),
        ("stock tool calls", stock["tool_calls"], 5), ("stock edits", stock["edits"], 2),
        ("stock failed edits", stock["failed_edits"], 1), ("stock denied", stock["counts"].get("call denied"), 1),
        # Neither edit landed, so nothing was changed and nothing needed a run.
        ("stock done without a run", stock["done_without_run"], 0), ("stock interruptions", stock["interruptions"], 1),
        ("stock asks", stock["asks"], 1), ("stock wait", stock["ask_waits_ms"], [5_000]),
        ("stock corrections", stock["owner_corrections"], 1), ("stock torn", stock["torn_lines"], 1),
        ("stock tokens read", stock["tokens"]["cache_read"], 2115),
        ("stock misses", stock["cache_misses"], 1), ("stock lost", stock["cache_miss_tokens"], 900),
        ("reason: window", _reason([("window", 1)], 0), "window rewritten"),
        ("reason: set", _reason([("set", 1), ("told", 2)], 0), "options changed"),
        ("reason: idle", _reason([], 400_000), "idle 5 min or more"), ("reason: none", _reason([], 1_000), "unknown"),
        ("stock kind", stock["kind"], "claude-code"), ("census counts fields", seen["replied"].get("stop"), 14),
        ("unknown is null", audit({"kind": "cdeck", "path": "x", "events": rig.events[:2], "opened": rig.events[0]},
                                  {})["tokens"], None),
    ]
    failed = [(name, have, want) for name, have, want in checks if have != want]
    for name, have, want in failed:
        print(f"  FAIL {name}: got {have!r}, want {want!r}")
    print(f"audit.py self-test: {len(checks) - len(failed)} of {len(checks)} checks hold"
          + ("" if not failed else f"; {len(failed)} failed"))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
