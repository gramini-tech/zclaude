#!/usr/bin/env python3
"""The comparison of plan 0001, Part K: the same tasks under several arms, and a verdict a hypothesis.

A plan file (JSON, shape in tasks.example.json) names the tasks, the arms, the limits and which arms
are compared. Each run is one task under one arm in a clone of its own: the agent's command, its
limits of time and tokens, then checks that no arm has seen. One JSON line a run is appended to the
results; a second start reads them and goes on. The order is random, arms alternate, and the seed
in the plan makes it the same order after a restart. Never a gate: this spends real tokens.

    python3 rust/bench/harness.py PLAN.json --dry-run       what would run, in order; touches nothing
    python3 rust/bench/harness.py PLAN.json --verify        every check on the starting commits
    python3 rust/bench/harness.py PLAN.json --pilot         the pilot's tasks, arms and repeats
    python3 rust/bench/harness.py PLAN.json                 all of it, resuming
    python3 rust/bench/harness.py PLAN.json --report        the verdicts from the results so far
    python3 rust/bench/harness.py PLAN.json --blind DIR     the patches in pairs, their arms unnamed
    python3 rust/bench/harness.py --self-test

Placeholders in an arm's `run`, `resume`, `env`, `ledger`, `record` and `usage`: {prompt}, {clone},
{run} (the run's folder) and {id}. In a container they are the paths inside it. An arm's `record`
is a list of globs under the run's folder (`stdout` holds what the command printed, which for
`cdeck run --json` is the session's log). Its `ledger` is the folder of day files, or one file. Its `setup` are
shell lines run in the clone before the work. A task's `restore` are shell lines run there after the work and before the
checks: they put back what git does not hold and a run may have cleaned away. An arm's `between` is a command run after
each story of a chain but the last, where the work ran. Its `notes` is a JSON file that the run leaves: its numbers replace the record's. A task's `arm` gives
an arm other settings for that task alone. The plan's `room` leaves the account to its owner: `read` is a command that
prints {window: {"pct", "resets"}}, `at_most` what of each may be used when a run starts, and `patience` how many seconds
a reset is waited for before the runner stops instead. An arm's `go_on` is the command that takes up a run which the
provider cut short, once there is room; its time does not count while it waits. `checks_at_once` checks of a step run together; with more than one, no check
may change the clone.
"""

import argparse
import collections
import concurrent.futures
import glob
import hashlib
import json
import math
import os
import random
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

POLL_S = 1.0
METER_S = 10.0
CHECK_S = 900
RESAMPLES = 10_000
MARK = ".bench-run"
# Statuses that are a result. `infra` is not: the run never started, and is tried again. Nor is
# `provider`: the run failed at a request that the provider refused, whichever arm it was.
FINAL = ("done", "failed", "timeout", "tokens")
PROVIDER_TRIES = 3
# How old a reading of the account's windows may be, and how often a run is taken up again.
ROOM_S = 300
GO_ON_TRIES = 5
GO_ON = "The provider had no room for a while. Go on with the work where it stopped."
ADDED = ("model_calls", "turns", "tool_calls", "calling_turns", "interruptions", "owner_corrections",
         "asks", "standing_still_ms", "failed_edits", "re_reads", "read_only_after_read_only",
         "done_without_run", "cache_misses")


class Problem(Exception):
    """Something the person can put right; the sentence says what."""


def auditor():
    """audit.py, beside this file: read only when a record has to be."""
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import audit  # noqa: PLC0415

    return audit


# The plan ########################################################################################################


def load(path: Path) -> dict:
    try:
        plan = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise Problem(f"{path} cannot be read as a plan: {error}") from error
    base = path.resolve().parent
    for key in ("tasks", "arms", "limits"):
        if not plan.get(key):
            raise Problem(f"the plan has no `{key}`")
    ids = [t.get("id") for t in plan["tasks"]]
    if len(set(ids)) != len(ids) or not all(ids):
        raise Problem("every task needs an `id`, and no two the same")
    for task in plan["tasks"]:
        for step in steps_of(task):
            if not step.get("prompt") and not step.get("prompt_file"):
                raise Problem(f"task {task['id']}: a step has no `prompt` or `prompt_file`")
            if not any(c.get("kind", "accept") == "accept" for c in step.get("checks", [])):
                raise Problem(f"task {task['id']}: a step has no check that accepts it")
        if not task.get("repo") or not task.get("commit"):
            raise Problem(f"task {task['id']} needs a `repo` and a `commit`")
    for name, arm in plan["arms"].items():
        if not arm.get("run") or not arm.get("record"):
            raise Problem(f"arm {name} needs `run` and `record`")
    named = [c[k] for c in plan.get("comparisons", []) for k in ("base", "treat", "split") if c.get(k)]
    named += plan.get("pilot", {}).get("arms", [])
    for name in named:
        if name not in plan["arms"]:
            raise Problem(f"there is no arm {name!r}")
    plan["_base"] = base
    plan["_work"] = (base / plan.get("work", "work")).resolve()
    plan["_out"] = (base / plan.get("out", "results.jsonl")).resolve()
    return plan


def steps_of(task: dict) -> list[dict]:
    """A chain is several stories in one clone; any other task is one step of itself."""
    return task.get("steps") or [task]


def stamp(plan: dict) -> str:
    """What must not change between two runs that are compared."""
    kept = {k: plan.get(k) for k in ("tasks", "arms", "limits")}
    return hashlib.sha256(json.dumps(kept, sort_keys=True).encode()).hexdigest()[:12]


def order(plan: dict, pilot: bool) -> list[tuple[str, str, int]]:
    """(task, arm, repeat): the first repeat of every task under the two arms of the first comparison, which answers
    most for the least, then the other arms, then the next repeat; what is no pair comes last. Each of these is
    shuffled within an arm and dealt an arm at a time."""
    rng = random.Random(plan.get("seed", 1))
    trial = plan.get("pilot", {}) if pilot else {}
    tasks = plan["tasks"]
    if pilot:
        chosen = trial.get("tasks", 2)
        tasks = [t for t in tasks if t["id"] in chosen] if isinstance(chosen, list) else tasks[:chosen]
    main = [plan["comparisons"][0][k] for k in ("base", "treat")] if plan.get("comparisons") else list(plan["arms"])
    rounds: dict[tuple, dict[str, list]] = {}
    for name in trial.get("arms") or list(plan["arms"]):
        arm = plan["arms"][name]
        for task in tasks:
            if task.get("arms") and name not in task["arms"]:
                continue
            repeats = trial.get("repeats") or task.get("repeats") or arm.get("repeats") or plan.get("repeats", 3)
            for repeat in range(1, repeats + 1):
                piles = rounds.setdefault((task.get("kind", "paired") != "paired", repeat, name not in main), {})
                piles.setdefault(name, []).append((task["id"], name, repeat))
    dealt = []
    for _, piles in sorted(rounds.items()):
        for pile in piles.values():
            rng.shuffle(pile)
        while names := [n for n, pile in piles.items() if pile]:
            rng.shuffle(names)
            if dealt and len(names) > 1 and names[0] == dealt[-1][1]:
                names.append(names.pop(0))
            dealt += [piles[n].pop() for n in names]
    return dealt


class Room:
    """What is left of the account's windows for a run to start."""

    def __init__(self, plan: dict, say=print, sleep=time.sleep):
        self.rule, self.say, self.sleep = plan.get("room"), say, sleep
        self.lock, self.read_at, self.known = threading.Lock(), 0.0, None

    def until(self) -> float:
        """When there is room again; 0 when there is now. Windows that cannot be read are not taken for empty."""
        if not self.rule:
            return 0.0
        with self.lock:
            if self.known is None or time.time() - self.read_at > ROOM_S:
                try:
                    said = subprocess.run(self.rule["read"], capture_output=True, text=True, timeout=60, check=True)
                    self.known = json.loads(said.stdout)
                except (OSError, ValueError, subprocess.SubprocessError):
                    self.known = None
                self.read_at = time.time()
            if self.known is None:
                return time.time() + ROOM_S
            if any(name not in self.known for name in self.rule["at_most"]):
                return time.time() + ROOM_S
            full = [self.known[name]["resets"] for name, limit in self.rule["at_most"].items()
                    if self.known[name]["pct"] > limit]
            return max([*full, time.time() + 1]) if full else 0.0

    def wait(self) -> bool:
        """Until there is room; no when that is further away than the plan's patience."""
        told = False
        while till := self.until():
            left = till - time.time()
            if left > self.rule.get("patience", 6 * 3600):
                return False
            if not told:
                self.say(f"waiting for room until {time.strftime('%d %b %H:%M', time.localtime(till))}")
                told = True
            self.sleep(min(max(left, 1), ROOM_S))
        return True


def fill(value, places: dict):
    if isinstance(value, str):
        for key, word in places.items():
            value = value.replace("{" + key + "}", word)
        return value
    if isinstance(value, list):
        return [fill(v, places) for v in value]
    if isinstance(value, dict):
        return {k: fill(v, places) for k, v in value.items()}
    return value


def limits_of(plan: dict, task: dict) -> dict:
    return {**plan["limits"], **task.get("limits", {})}


# Running #########################################################################################################


def group_mb(pid: int, container: str | None) -> float | None:
    """What the run holds now: its container, or its process group. A daemon outside is in neither."""
    try:
        if container:
            said = subprocess.run(["podman", "stats", "--no-stream", "--format", "{{.MemUsage}}", container],
                                  capture_output=True, text=True, timeout=20, check=True).stdout
            number = said.split("/")[0].strip()
            for unit, factor in (("GB", 1000.0), ("MB", 1.0), ("kB", 0.001), ("B", 0.000001)):
                if number.endswith(unit):
                    return float(number[: -len(unit)]) * factor
            return None
        if os.name != "posix":
            return None
        said = subprocess.run(["ps", "-A", "-o", "pgid=,rss="], capture_output=True, text=True,
                              timeout=20, check=True).stdout
        kib = [int(rss) for pgid, rss in (line.split() for line in said.splitlines()) if int(pgid) == pid]
        return sum(kib) / 1024 if kib else None
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def stop(proc: subprocess.Popen, container: str | None) -> None:
    """End what this run started, and nothing else: its container and its process group."""
    if container:
        subprocess.run(["podman", "kill", container], capture_output=True, check=False, timeout=60)
    if os.name != "posix":
        proc.kill()
    else:
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(proc.pid, sig)
            except (ProcessLookupError, PermissionError):
                break
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                continue
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        pass


def supervise(argv, *, cwd: Path, env: dict, out: Path, seconds: float, container: str | None = None,
              meter=None, tokens: float | None = None, kill_after: float | None = None,
              poll: float = POLL_S) -> dict:
    """Run one command to its end or to a limit. `argv` as a string goes to the shell."""
    began = time.monotonic()
    peak, spent, metered, why, code = None, None, began, None, None
    with out.open("ab") as log, out.with_name(out.name + ".err").open("ab") as err:
        try:
            proc = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=err,
                                    shell=isinstance(argv, str), start_new_session=os.name == "posix")
        except OSError as error:
            return {"why": "infra", "exit": None, "error": str(error), "seconds": 0.0, "peak_mb": None,
                    "tokens": None}
        try:
            while True:
                code = proc.poll()
                if code is not None:
                    break
                now = time.monotonic()
                held = group_mb(proc.pid, container)
                if held is not None:
                    peak = max(peak or 0.0, held)
                if meter and now - metered >= min(METER_S, poll * 10):
                    spent, metered = meter(), now
                if tokens is not None and spent is not None and spent >= tokens:
                    why = "tokens"
                elif now - began >= seconds:
                    why = "timeout"
                elif kill_after is not None and now - began >= kill_after:
                    why = "killed"
                if why:
                    break
                time.sleep(poll)
        finally:
            # Also on Ctrl-C, and for what a finished command left running behind it.
            stop(proc, container)
    if meter:
        spent = meter()
    return {"why": why, "exit": code, "seconds": round(time.monotonic() - began, 1),
            "peak_mb": None if peak is None else round(peak, 1), "tokens": spent}


def clone(task: dict, plan: dict, into: Path) -> None:
    """A clone at the task's commit with no way to push, and no untracked file of the source's."""
    source = str((plan["_base"] / task["repo"]).resolve())
    for args in (["clone", "--quiet", "--no-hardlinks", source, str(into)],
                 ["-C", str(into), "checkout", "--quiet", "--detach", task["commit"]],
                 ["-C", str(into), "remote", "remove", "origin"]):
        done = subprocess.run(["git", *args], capture_output=True, text=True, check=False)
        if done.returncode:
            raise Problem(f"task {task['id']}: git {args[0]} failed: {done.stderr.strip()[-400:]}")


def patch(source: Path, commit: str, into: Path) -> None:
    """Everything the run changed since the starting commit, new files too, but not cdeck's own folder: only one
    arm has it, and whoever reads the patches is not to know which."""
    subprocess.run(["git", "-C", str(source), "add", "--intent-to-add", "--all"], capture_output=True, check=False)
    done = subprocess.run(["git", "-C", str(source), "diff", "--binary", commit, "--", ".", ":(exclude).cdeck"],
                          capture_output=True, check=False)
    into.write_bytes(done.stdout)


def fresh(folder: Path) -> None:
    """An empty folder of this runner's: one that lacks its mark is somebody else's and stays."""
    if folder.exists():
        if not (folder / MARK).is_file():
            raise Problem(f"{folder} is there and this runner did not make it; move it away")
        shutil.rmtree(folder)
    folder.mkdir(parents=True)
    (folder / MARK).write_text("made by rust/bench/harness.py\n", encoding="utf-8")


def run_checks(checks: list, plan: dict, at: Path, folder: Path, label: str) -> dict:
    """{check id: passed}. A check is a shell command in the clone; `$CHECKS` is where the hidden ones are."""
    hidden = str((plan["_base"] / plan.get("checks_dir", "checks")).resolve())

    def one(check: dict) -> bool:
        out = folder / f"{label}.{check['id']}.log"
        out.unlink(missing_ok=True)
        image = plan.get("check_image")
        if image:
            name = f"bench-check-{secrets.token_hex(6)}"
            argv = ["podman", "run", "--rm", "--name", name, "--volume", f"{at}:/work",
                    "--volume", f"{hidden}:/checks:ro", "--env", "CHECKS=/checks", "--workdir", "/work",
                    image, "sh", "-c", check["run"]]
        else:
            name, argv = None, check["run"]
        ran = supervise(argv, cwd=at, env={**os.environ, "CHECKS": hidden}, out=out,
                        seconds=check.get("seconds", CHECK_S), container=name)
        return ran["why"] is None and ran["exit"] == 0

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, plan.get("checks_at_once", 1))) as pool:
        return dict(zip([c["id"] for c in checks], pool.map(one, checks)))


def baseline(task: dict, plan: dict, prepare) -> dict:
    """Every step's checks on the starting commit, once a task, kept for the next start."""
    folder = plan["_work"] / "baseline" / task["id"]
    kept = folder / "baseline.json"
    key = hashlib.sha256(json.dumps(task, sort_keys=True).encode()).hexdigest()
    if kept.is_file():
        saved = json.loads(kept.read_text(encoding="utf-8"))
        if saved.get("task") == key:
            return saved["passed"]
    fresh(folder)
    at = folder / "clone"
    prepare(task, plan, at)
    for command in task.get("setup", []):
        ran = supervise(command, cwd=at, env=dict(os.environ), out=folder / "setup.log", seconds=CHECK_S)
        if ran["exit"] != 0:
            raise Problem(f"task {task['id']}: setup failed; see {folder / 'setup.log'}")
    checks = [c for step in steps_of(task) for c in step.get("checks", [])]
    passed = run_checks(checks, plan, at, folder, "before")
    shutil.rmtree(at)
    kept.write_text(json.dumps({"task": key, "passed": passed}), encoding="utf-8")
    return passed


def ledger_totals(path: Path, weigh) -> dict | None:
    """All rows of a run's own ledger, children and the house included: the same count for every arm."""
    totals: collections.Counter = collections.Counter()
    for file in sorted(path.glob("*.jsonl")) if path.is_dir() else [path] if path.is_file() else []:
        for raw in file.read_text(encoding="utf-8", errors="replace").splitlines():
            try:
                row = json.loads(raw)
                usage = row.get("usage")
            except (ValueError, AttributeError):
                continue
            totals["retries"] += max(0, (row.get("attempts") or 1) - 1)
            if not isinstance(usage, dict):
                continue
            one = {"input": usage.get("input", 0), "output": usage.get("output", 0),
                   "cache_read": usage.get("cacheRead", 0), "cache_creation": usage.get("cacheCreation", 0)}
            totals.update(one)
            totals["requests"] += 1
            weighted = weigh(one)
            totals["weighted_tokens"] += weighted
            if row.get("why") == "house":
                totals["house_tokens"] += weighted
                totals["house_requests"] += 1
    return dict(totals) if totals["requests"] else None


def refused_last(path: Path) -> str | None:
    """Why the provider refused the last request of a run, when it did."""
    files = sorted(path.glob("*.jsonl")) if path.is_dir() else [path] if path.is_file() else []
    for raw in reversed([line for file in files for line in file.read_text(encoding="utf-8").splitlines()]):
        try:
            row = json.loads(raw)
            refused = row["status"] == 429 or row["status"] >= 500
            return f"{row['status']}: {row.get('error')}" if refused else None
        except (ValueError, KeyError, TypeError):
            continue
    return None


def records(arm: dict, places: dict, folder: Path) -> list[Path]:
    found = []
    for pattern in fill(arm["record"], places):
        found += [Path(p) for p in glob.glob(str(folder / pattern), recursive=True)]
    return sorted({p for p in found if p.is_file() and p.stat().st_size})


def read_audits(arm: dict, paths: list[Path], reader) -> list[dict]:
    rows = []
    for path in paths:
        try:
            rows.append(reader.audit(reader.read_record(path, arm.get("record_kind", "auto"))))
        except (OSError, reader.Problem):
            continue
    return rows


def combined(rows: list[dict]) -> dict:
    """Several records of one run (its children have their own): counts are added."""
    if not rows:
        return {}
    out = {k: sum(r[k] for r in rows if r.get(k) is not None) if any(r.get(k) is not None for r in rows) else None
           for k in ADDED}
    out["calls_per_turn"] = out["tool_calls"] / out["calling_turns"] if out["calling_turns"] else None
    metered = [r for r in rows if r.get("weighted_tokens") is not None]
    out["weighted_tokens"] = sum(r["weighted_tokens"] for r in metered) if metered else None
    breaches: collections.Counter = collections.Counter()
    for row in rows:
        breaches.update(row.get("breaches") or {})
    out["breaches"] = dict(breaches)
    return out


def last_words(paths: list[Path], reader) -> str:
    """What the run said last, for the claim of done."""
    said = ""
    for path in paths[:1]:
        for event in reader.read_record(path)["events"]:
            if event["event"] == "replied":
                text = " ".join(p.get("text", "") for p in event.get("parts") or [] if p.get("type") == "text")
                said = text or said
    return said


def command_of(arm: dict, argv: list, places: dict, clone_at: Path, run_at: Path):
    """The arm's command, in its container when it has one."""
    box = arm.get("container")
    env = fill(arm.get("env", {}), places)
    argv = fill(argv, places)
    if not box:
        return argv, None, {**os.environ, **env}
    name = f"bench-{places['id']}-{secrets.token_hex(3)}"
    full = ["podman", "run", "--rm", "--name", name, "--volume", f"{clone_at}:/work", "--volume",
            f"{run_at}:/bench", "--workdir", "/work"]
    for key, value in env.items():
        full += ["--env", f"{key}={value}"]
    full += [str(a) for a in box.get("args", [])] + [box["image"], *argv]
    return full, name, dict(os.environ)


def run_one(plan: dict, unit: tuple, *, reader, prepare=clone, keep: bool = False, poll: float = POLL_S,
            room: Room | None = None) -> dict:
    task_id, arm_name, repeat = unit
    task = next(t for t in plan["tasks"] if t["id"] == task_id)
    arm = {**plan["arms"][arm_name], **task.get("arm", {}).get(arm_name, {})}
    limits = limits_of(plan, task)
    row = {"task": task_id, "arm": arm_name, "repeat": repeat, "kind": task.get("kind", "paired"),
           "plan": stamp(plan), "at": int(time.time())}
    before = baseline(task, plan, prepare)
    folder = plan["_work"] / "runs" / f"{task_id}.{arm_name}.{repeat}"
    fresh(folder)
    at = folder / "clone"
    prepare(task, plan, at)
    for command in [*task.get("setup", []), *arm.get("setup", [])]:
        ran = supervise(command, cwd=at, env=dict(os.environ), out=folder / "setup.log", seconds=CHECK_S)
        if ran["exit"] != 0:
            return {**row, "status": "infra", "error": "setup failed"}
    boxed = bool(arm.get("container"))
    places = {"clone": "/work" if boxed else str(at), "run": "/bench" if boxed else str(folder),
              "id": f"{task_id}-{arm_name}-{repeat}".lower()}
    host = {**places, "clone": str(at), "run": str(folder)}
    ledger = Path(fill(arm["ledger"], host)) if arm.get("ledger") else None

    def meter() -> float | None:
        if ledger:
            total = ledger_totals(ledger, reader.weigh)
            return total["weighted_tokens"] if total else None
        return combined(read_audits(arm, records(arm, host, folder), reader)).get("weighted_tokens")

    window = [usage_now(arm, host)]
    passed, told, returned, seconds, peak, why, code = [], [], 0, 0.0, None, None, 0
    seen_failed: set[str] = set()
    for number, step in enumerate(steps_of(task)):
        text = step.get("prompt") or (plan["_base"] / step["prompt_file"]).read_text(encoding="utf-8")
        if told:
            text = "These checks of your earlier work failed:\n" + "".join(f"- {t}\n" for t in told) + "\n" + text
        salt = f"run {secrets.token_hex(8)}"
        if arm.get("salt_file") and number == 0:
            target = at / arm["salt_file"]
            old = target.read_text(encoding="utf-8") if target.is_file() else ""
            target.write_text(f"<!-- {salt} -->\n{old}", encoding="utf-8")
        places["prompt"] = host["prompt"] = f"{salt}\n\n{text}"
        left = limits["seconds"] - seconds
        argv, name, env = command_of(arm, arm["run"], places, at, folder)
        kill_after = limits.get("kill_after") if arm.get("resume") else None
        ran = supervise(argv, cwd=at, env=env, out=folder / "stdout", seconds=max(left, 0), container=name,
                        meter=meter, tokens=limits.get("tokens"), kill_after=kill_after, poll=poll)
        if ran["why"] == "killed":
            seconds += ran["seconds"]
            argv, name, env = command_of(arm, arm["resume"], places, at, folder)
            ran = supervise(argv, cwd=at, env=env, out=folder / "stdout", seconds=max(limits["seconds"] - seconds, 0),
                            container=name, meter=meter, tokens=limits.get("tokens"), poll=poll)
            row["forced_kill"] = True
        seconds += ran["seconds"]
        peak = most(peak, ran["peak_mb"])
        while (not ran["why"] and ran["exit"] and room and arm.get("go_on") and ledger and refused_last(ledger)
               and row.get("taken_up", 0) < GO_ON_TRIES and room.wait()):
            row["taken_up"] = row.get("taken_up", 0) + 1
            places["prompt"] = GO_ON
            argv, name, env = command_of(arm, arm["go_on"], places, at, folder)
            ran = supervise(argv, cwd=at, env=env, out=folder / "stdout", seconds=max(limits["seconds"] - seconds, 0),
                            container=name, meter=meter, tokens=limits.get("tokens"), poll=poll)
            seconds += ran["seconds"]
            peak = most(peak, ran["peak_mb"])
        why, code = ran["why"], ran["exit"]
        if why == "infra":
            return {**row, "status": "infra", "error": ran["error"]}
        for command in task.get("restore", []):
            supervise(command, cwd=at, env=dict(os.environ), out=folder / "restore.log", seconds=CHECK_S)
        results = run_checks(step.get("checks", []), plan, at, folder, f"after{number}")
        for check in step.get("checks", []):
            kind = check.get("kind", "accept")
            if kind == "accept" and before.get(check["id"]):
                row.setdefault("vacuous", []).append(check["id"])
            ok = results[check["id"]] or (kind == "regression" and not before.get(check["id"]))
            passed.append({"step": number, "id": check["id"], "kind": kind, "ok": ok})
        failed = [c for c in step.get("checks", []) if not passed_of(passed, number, c["id"])]
        returned += sum(1 for c in failed if c.get("mistake", c["id"]) in seen_failed)
        seen_failed |= {c.get("mistake", c["id"]) for c in failed}
        told = [c.get("says", c["id"]) for c in failed]
        if why:
            break
        if arm.get("between") and number + 1 < len(steps_of(task)):
            argv, name, env = command_of(arm, arm["between"], places, at, folder)
            supervise(argv, cwd=at, env=env, out=folder / "between", seconds=CHECK_S, container=name)

    paths = records(arm, host, folder)
    measured = combined(read_audits(arm, paths, reader))
    total = ledger_totals(ledger, reader.weigh) if ledger else None
    if total:
        measured.update({k: total.get(k) for k in ("weighted_tokens", "requests", "retries")})
        measured["house_tokens"] = total.get("house_tokens", 0)
        # A record holds its own session's calls only; the ledger has the children's and the checks' too.
        measured["model_calls"] = total["requests"] - total.get("house_requests", 0)
    measured.update(noted(arm, host))
    expected = sum(len(s.get("checks", [])) for s in steps_of(task))
    accepted = len(passed) == expected and all(p["ok"] for p in passed)
    claimed = bool(paths) and reader.claims_done(last_words(paths, reader))
    window.append(usage_now(arm, host))
    patch_of = folder / "patch.diff"
    if (at / ".git").exists():
        patch(at, task["commit"], patch_of)
    if not keep:
        shutil.rmtree(at, ignore_errors=True)
    status = why if why in ("timeout", "tokens") else "done" if code == 0 else "failed"
    refused = refused_last(ledger) if ledger and status == "failed" else None
    if refused:
        row["error"] = refused
        status = "provider"
    return {**row, "status": status, "exit": code, "seconds": round(seconds, 1), "peak_mb": peak,
            "accepted": accepted, "claimed_done": claimed, "false_claim": claimed and not accepted,
            "checks": passed, "returned": returned if task.get("steps") else None,
            "tokens_from": "ledger" if total else "record" if measured.get("weighted_tokens") is not None else None,
            "window_points": None if None in window else round(window[1] - window[0], 2),
            "patch": str(patch_of) if patch_of.is_file() else None, "records": len(paths), **measured}


def most(*values: float | None) -> float | None:
    return max((v for v in values if v is not None), default=None)


def noted(arm: dict, places: dict) -> dict:
    """The numbers of the file that the run itself left, for what a record does not tell."""
    if not arm.get("notes"):
        return {}
    try:
        left = json.loads(Path(fill(arm["notes"], places)).read_text(encoding="utf-8"))
        return {k: v for k, v in left.items() if isinstance(v, (int, float))}
    except (OSError, ValueError, AttributeError):
        return {}


def passed_of(passed: list, step: int, check: str) -> bool:
    return any(p["ok"] for p in passed if p["step"] == step and p["id"] == check)


def usage_now(arm: dict, places: dict) -> float | None:
    """The share of the plan's window that is used, as the arm's `usage` command prints it."""
    if not arm.get("usage"):
        return None
    try:
        said = subprocess.run(fill(arm["usage"], places), capture_output=True, text=True, timeout=60, check=True)
        return float(said.stdout.strip())
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def read_results(path: Path) -> list[dict]:
    """One row a run, the last that was written; a line that a killed runner did not finish is skipped."""
    rows: dict[tuple, dict] = {}
    if path.is_file():
        for raw in path.read_text(encoding="utf-8").split("\n"):
            try:
                row = json.loads(raw)
                rows[row["task"], row["arm"], row["repeat"]] = row
            except (ValueError, KeyError, TypeError):
                continue
    return list(rows.values())


def run_all(plan: dict, units: list, *, reader, prepare=clone, keep=False, allow_changed=False,
            poll: float = POLL_S, say=print) -> int:
    out = plan["_out"]
    rows = read_results(out)
    changed = [r for r in rows if r.get("plan") != stamp(plan)]
    if changed and not allow_changed:
        raise Problem(f"{len(changed)} results in {out} were run with other tasks, arms or limits: the comparison "
                      "starts again in a new `out` file, or pass --allow-changed and say so in the report")
    have = {(r["task"], r["arm"], r["repeat"]) for r in rows if r.get("status") in FINAL}
    todo = [u for u in units if u not in have]
    spent = sum((r.get("weighted_tokens") or 0) + r.get("lost_tokens", 0) for r in rows)
    # Of the runs that the provider ended: how many, and what they cost.
    lost = {(r["task"], r["arm"], r["repeat"]):
            (r.get("ended_by_provider", 0), r.get("lost_tokens", 0) + (r.get("weighted_tokens") or 0)
             * (r.get("status") == "provider")) for r in rows}
    tries: collections.Counter = collections.Counter()
    ceiling = plan["limits"].get("total_tokens")
    say(f"{len(units)} runs, {len(units) - len(todo)} done before, {len(todo)} to go")
    out.parent.mkdir(parents=True, exist_ok=True)
    locks = {t["id"]: threading.Lock() for t in plan["tasks"]}
    bad, room = 0, Room(plan, say)

    def one(unit: tuple) -> dict:
        try:
            with locks[unit[0]]:
                baseline(next(t for t in plan["tasks"] if t["id"] == unit[0]), plan, prepare)
            return run_one(plan, unit, reader=reader, prepare=prepare, keep=keep, poll=poll, room=room)
        except (OSError, Problem, subprocess.SubprocessError) as error:
            return {"task": unit[0], "arm": unit[1], "repeat": unit[2], "plan": stamp(plan), "status": "infra",
                    "error": str(error)}

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, plan.get("at_once", 4))) as pool:
        waiting, running = list(todo), set()
        while waiting or running:
            while waiting and len(running) < max(1, plan.get("at_once", 4)):
                if ceiling and spent >= ceiling:
                    say(f"stopped: {spent:.0f} weighted tokens, the plan's limit is {ceiling}; {len(waiting)} not run")
                    waiting = []
                    break
                if room.until():
                    if running:
                        break
                    if not room.wait():
                        say(f"stopped: the account has no room for a long while; {len(waiting)} not run, start again then")
                        waiting = []
                        break
                running.add(pool.submit(one, waiting.pop(0)))
            if not running:
                break
            done, running = concurrent.futures.wait(running, timeout=ROOM_S if waiting else None,
                                                    return_when=concurrent.futures.FIRST_COMPLETED)
            for future in done:
                row = future.result()
                spent += row.get("weighted_tokens") or 0
                bad += row["status"] == "infra"
                unit = (row["task"], row["arm"], row["repeat"])
                times, tokens = lost.get(unit, (0, 0))
                if row["status"] == "provider":
                    times += 1
                    tries[unit] += 1
                    lost[unit] = (times, tokens + (row.get("weighted_tokens") or 0))
                    if tries[unit] < PROVIDER_TRIES:
                        waiting.append(unit)
                    else:
                        bad += 1
                if times:
                    row.update(ended_by_provider=times, lost_tokens=tokens)
                with out.open("a", encoding="utf-8") as file:
                    file.write(json.dumps(row) + "\n")
                    file.flush()
                    os.fsync(file.fileno())
                say(f"{row['task']} {row['arm']} #{row['repeat']}: {row['status']}"
                    + (f", accepted {row['accepted']}" if "accepted" in row else f" ({row.get('error')})"))
    return 1 if bad else 0


# Verdicts ########################################################################################################


def geometric(values: list[float]) -> float:
    return math.exp(sum(math.log(v) for v in values) / len(values))


def interval(ratios: list[float], seed: int = 1) -> tuple[float, float] | None:
    """95% of the geometric means of tasks drawn again with replacement; one task has no spread."""
    if len(ratios) < 2:
        return None
    rng = random.Random(seed)
    means = sorted(geometric(rng.choices(ratios, k=len(ratios))) for _ in range(RESAMPLES))
    return means[int(0.025 * RESAMPLES)], means[int(0.975 * RESAMPLES) - 1]


def per_accepted(rows: list[dict], field: str) -> float | None:
    """All that the arm spent on a task, over what was accepted of it."""
    accepted = sum(1 for r in rows if r.get("accepted"))
    if not accepted or any(r.get(field) is None for r in rows):
        return None
    return sum(r[field] for r in rows) / accepted


def paired(rows: list[dict], base: str, treat: str, field: str) -> dict:
    by: dict[tuple, list] = collections.defaultdict(list)
    for row in rows:
        by[row["task"], row["arm"]].append(row)
    ratios, left_out = [], 0
    for task in sorted({t for t, _ in by}):
        if (task, base) not in by or (task, treat) not in by:
            continue
        a, b = per_accepted(by[task, base], field), per_accepted(by[task, treat], field)
        if a and b:
            ratios.append(b / a)
        else:
            left_out += 1
    return {"tasks": len(ratios), "left_out": left_out, "ratio": geometric(ratios) if ratios else None,
            "interval": interval(ratios)}


def cheaper(found: dict, threshold: float, ceiling: float, also: bool | None = True) -> str:
    """holds: the ratio is within the threshold and its upper end under the ceiling; fails: all of it is above."""
    if found["ratio"] is None or found["interval"] is None or also is None or found["left_out"]:
        return "undecided"
    low, high = found["interval"]
    if low > threshold or not also:
        return "fails"
    return "holds" if found["ratio"] <= threshold and high < ceiling else "undecided"


def at_most(base: float | None, treat: float | None, share: float) -> str:
    if base is None or treat is None or base == 0:
        return "undecided"
    return "holds" if treat <= share * base else "fails"


def mean(values: list) -> float | None:
    known = [v for v in values if v is not None]
    return sum(known) / len(known) if known else None


def verdicts(rows: list[dict], base: str, treat: str) -> list[dict]:
    """H1 to H8 for one comparison, each with what it was read from."""
    of = {arm: [r for r in rows if r["arm"] == arm and r.get("status") in FINAL] for arm in (base, treat)}
    pairs = [r for arm in of.values() for r in arm if r.get("kind") == "paired"]
    longs = {a: [r for r in of[a] if r.get("kind") == "long"] for a in of}
    chains = {a: [r for r in of[a] if r.get("kind") == "chain"] for a in of}
    out = []

    def add(name: str, measure: str, a, b, verdict: str, note: str = "", **more) -> None:
        out.append({"h": name, "measure": measure, "base": a, "treat": b, "verdict": verdict, "note": note, **more})

    def side(arm: str, field: str):
        return mean([r.get(field) for r in pairs if r["arm"] == arm])

    cost = paired(pairs, base, treat, "weighted_tokens")
    dropped = f"{cost['left_out']} tasks with nothing accepted or nothing counted" if cost["left_out"] else ""
    add("H1", "weighted tokens per accepted task", side(base, "weighted_tokens"), side(treat, "weighted_tokens"),
        cheaper(cost, 0.70, 0.85), dropped, **cost)
    calls = paired(pairs, base, treat, "model_calls")
    per_turn = side(treat, "calls_per_turn")
    add("H2", "model calls per accepted task", side(base, "model_calls"), side(treat, "model_calls"),
        cheaper(calls, 0.70, 1.0, None if per_turn is None else per_turn >= 1.5),
        "" if per_turn is None else f"{per_turn:.2f} calls a turn, 1.5 needed", **calls)

    shares, spread, enough = {}, 0.0, True
    for arm in (base, treat):
        mine = [r for r in pairs if r["arm"] == arm]
        shares[arm] = mean([float(r["accepted"]) for r in mine])
        repeats = [mean([float(r["accepted"]) for r in mine if r["repeat"] == n])
                   for n in sorted({r["repeat"] for r in mine})]
        if len(repeats) > 1:
            spread = max(spread, max(repeats) - min(repeats))
        else:
            enough = False
    add("H3", "accepted share", shares[base], shares[treat],
        ("holds" if shares[base] - shares[treat] <= spread + 1e-9 else "fails") if enough else "undecided",
        f"spread between repeats {spread:.2f}" if enough else "needs two repeats")

    lies = {a: mean([float(r["false_claim"]) for r in pairs if r["arm"] == a]) for a in (base, treat)}
    add("H4", "share of runs claiming done that the checks refute", lies[base], lies[treat],
        at_most(lies[base], lies[treat], 0.5), "a claim is the last reply saying done")

    def stops(mine: list) -> float | None:
        return mean([None if r.get("interruptions") is None else
                     r["interruptions"] + (r.get("owner_corrections") or 0) + (r.get("asks") or 0) for r in mine])

    a, b = stops(longs[base]), stops(longs[treat])
    add("H5", "stops, corrections and asks in the long run", a, b,
        "undecided" if a is None or b is None else "holds" if b < a else "fails",
        f"{len(longs[treat])} long run(s): a case to read" if longs[treat] else "no long run yet")
    peaks = [r["peak_mb"] for r in of[treat] if r.get("peak_mb") is not None]
    add("H6", "peak memory, MB (60 at most)", None, max(peaks, default=None),
        "undecided" if not peaks else "holds" if max(peaks) <= 60 else "fails",
        "the run's container or process group; a worker a daemon outside started is not in it")
    a, b = (mean([r.get("standing_still_ms") for r in longs[x]]) for x in (base, treat))
    add("H7", "time standing still in the long run, ms", a, b, at_most(a, b, 0.25))

    back = {x: mean([r.get("returned") for r in chains[x]]) for x in (base, treat)}
    house = [r["house_tokens"] / r["weighted_tokens"] for r in chains[treat]
             if r.get("house_tokens") is not None and r.get("weighted_tokens")]
    spent = {x: per_accepted(chains[x], "weighted_tokens") for x in (base, treat)}
    parts = [at_most(back[base], back[treat], 0.5),
             "undecided" if not house else "holds" if max(house) <= 0.01 else "fails",
             "undecided" if None in spent.values() else "holds" if spent[treat] <= spent[base] else "fails"]
    add("H8", "corrected mistakes that return", back[base], back[treat],
        "fails" if "fails" in parts else "holds" if parts == ["holds"] * 3 else "undecided",
        f"returns {parts[0]}, house share {parts[1]}, tokens {parts[2]}")
    return out


def report(plan: dict, rows: list[dict]) -> str:
    def show(value) -> str:
        return "-" if value is None else f"{value:.3f}" if abs(value) < 100 else f"{value:.0f}"

    lines = [f"{len(rows)} runs, {sum(r.get('status') == 'infra' for r in rows)} never started, "
             f"{sum(r.get('weighted_tokens') or 0 for r in rows):.0f} weighted tokens"]
    ended = collections.Counter({r["arm"]: 0 for r in rows})
    for row in rows:
        ended[row["arm"]] += row.get("ended_by_provider", 0)
    if any(ended.values()):
        lines.append("runs that failed at a request the provider refused, and were run again: "
                     + ", ".join(f"{arm} {n}" for arm, n in sorted(ended.items())))
    sources = {r.get("tokens_from") for r in rows if r.get("status") in FINAL}
    if len(sources) > 1:
        lines.append(f"warning: tokens were counted in different ways ({sorted(map(str, sources))})")
    vacuous = sorted({f"{r['task']}:{c}" for r in rows for c in r.get("vacuous", [])})
    if vacuous:
        lines.append(f"warning: these checks passed before any work, so they accept nothing: {', '.join(vacuous)}")
    for comparison in plan.get("comparisons", []):
        base, treat = comparison["base"], comparison["treat"]
        lines += ["", f"## {comparison.get('name', treat)}: arm {treat} against arm {base}", "",
                  "| H | measure | base | treat | ratio [95%] | verdict | note |", "|---|---|---|---|---|---|---|"]
        for v in verdicts(rows, base, treat):
            ratio = show(v.get("ratio"))
            if v.get("interval"):
                ratio += f" [{show(v['interval'][0])}, {show(v['interval'][1])}], {v['tasks']} tasks"
            lines.append(f"| {v['h']} | {v['measure']} | {show(v['base'])} | {show(v['treat'])} | {ratio} "
                         f"| {v['verdict']} | {v['note']} |")
        if comparison.get("split"):
            middle = comparison["split"]
            pairs = [r for r in rows if r.get("kind") == "paired" and r.get("status") in FINAL]
            loop, opinions = (paired(pairs, a, b, "weighted_tokens") for a, b in ((base, middle), (middle, treat)))
            lines += ["", f"Split by arm {middle}: the loop {show(loop['ratio'])}, the opinions "
                      f"{show(opinions['ratio'])} (weighted tokens per accepted task)."]
    return "\n".join(lines)


def blind(plan: dict, rows: list[dict], into: Path) -> int:
    """Each task's patches in pairs, `a` and `b` drawn by chance; the key is written apart from them."""
    rng = random.Random(secrets.randbits(64))
    into.mkdir(parents=True, exist_ok=True)
    key, made = {}, 0
    for comparison in plan.get("comparisons", []):
        for task in plan["tasks"]:
            found = [[r for r in rows if r["task"] == task["id"] and r["arm"] == comparison[side] and r.get("patch")]
                     for side in ("base", "treat")]
            for first, second in zip(*found):
                pair = [first, second]
                rng.shuffle(pair)
                made += 1
                for letter, row in zip("ab", pair):
                    name = f"pair{made:02d}-{task['id']}-{letter}.diff"
                    shutil.copyfile(row["patch"], into / name)
                    key[name] = {"arm": row["arm"], "repeat": row["repeat"]}
    (into.parent / f"{into.name}.key.json").write_text(json.dumps(key, indent=1), encoding="utf-8")
    return made


def dry_run(plan: dict, units: list) -> str:
    have = {(r["task"], r["arm"], r["repeat"]) for r in read_results(plan["_out"]) if r.get("status") in FINAL}
    lines = [f"plan {stamp(plan)}: {len(units)} runs, {len(have & set(units))} done before, at most "
             f"{plan.get('at_once', 4)} at once", f"results: {plan['_out']}", f"work:    {plan['_work']}", ""]
    for name, arm in plan["arms"].items():
        box = arm.get("container")
        counted = "its ledger" if arm.get("ledger") else "its record (the token limit needs usage in it)"
        lines.append(f"arm {name}: {' '.join(arm['run'])}" + (f"  [in {box['image']}]" if box else ""))
        lines.append(f"       tokens counted from {counted}")
    lines.append("")
    for n, (task_id, arm, repeat) in enumerate(units, 1):
        task = next(t for t in plan["tasks"] if t["id"] == task_id)
        limits = limits_of(plan, task)
        lines.append(f"{n:4}. {task_id:<20} {arm:<10} #{repeat}  {limits['seconds']} s, "
                     f"{limits.get('tokens', 'no')} tokens, {len(steps_of(task))} step(s)"
                     + ("  (done)" if (task_id, arm, repeat) in have else ""))
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("plan", nargs="?", type=Path)
    for flag in ("self-test", "dry-run", "pilot", "verify", "report", "keep", "allow-changed"):
        parser.add_argument(f"--{flag}", action="store_true")
    parser.add_argument("--blind", type=Path, metavar="DIR")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.plan:
        parser.error("give a plan file")
    try:
        plan = load(args.plan)
        units = order(plan, args.pilot)
        if args.dry_run:
            print(dry_run(plan, units))
        elif args.report:
            print(report(plan, read_results(plan["_out"])))
        elif args.blind:
            print(f"{blind(plan, read_results(plan['_out']), args.blind)} pairs written to {args.blind}")
        elif args.verify:
            wrong = 0
            for task in plan["tasks"]:
                passed = baseline(task, plan, clone)
                for step in steps_of(task):
                    for check in step.get("checks", []):
                        accepts = check.get("kind", "accept") == "accept"
                        wrong += passed[check["id"]] == accepts
                        print(f"{task['id']} {check['id']}: {'passes' if passed[check['id']] else 'fails'} before"
                              + ("  (an accepting check must fail)" if accepts and passed[check["id"]] else ""))
            return 1 if wrong else 0
        else:
            return run_all(plan, units, reader=auditor(), keep=args.keep, allow_changed=args.allow_changed)
    except Problem as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


# The self-test ###################################################################################################
#
# A made-up project and two "agents" that are one-line programs, run for real: processes, limits, checks,
# results and resuming. The auditor is stood in for (its own self-test holds it), and the clone is a copy,
# so that nothing here writes to git or asks a model.

AGENT = """
import json, pathlib, sys, time
mode, prompt = sys.argv[1], sys.argv[2]
if mode == "hangs":
    time.sleep(60)
if mode == "works":
    pathlib.Path("feature.txt").write_text("here")
words = "Done." if mode != "quits" else "I could not."
print(json.dumps({"mode": mode, "words": words, "salted": prompt.startswith("run "), "tokens": 100}), flush=True)
"""


class StandIn:
    """What the runner asks of the auditor, for the fake agents' one line."""

    class Problem(Exception):
        pass

    @staticmethod
    def read_record(path: Path, _kind: str = "auto") -> dict:
        said = json.loads(path.read_text(encoding="utf-8").splitlines()[-1])
        parts = [{"type": "text", "text": said["words"]}]
        return {"said": said, "events": [{"event": "replied", "parts": parts}]}

    @staticmethod
    def audit(record: dict) -> dict:
        return {**dict.fromkeys(ADDED, 0), "weighted_tokens": record["said"]["tokens"], "calls_per_turn": None}

    @staticmethod
    def weigh(usage: dict) -> float:
        return usage["input"] + usage["output"]

    @staticmethod
    def claims_done(text: str) -> bool:
        return text.startswith("Done")


def self_test() -> int:
    here = Path(__file__).resolve().parents[2] / "tmp" / "work" / "bench"
    scratch = Path(tempfile.mkdtemp(prefix="harness-", dir=here if here.is_dir() else None))
    checks: list[tuple] = []
    try:
        (scratch / "project").mkdir()
        (scratch / "project" / "README").write_text("a made-up project\n", encoding="utf-8")
        (scratch / "agent.py").write_text(AGENT, encoding="utf-8")
        python = sys.executable

        def arm(mode: str) -> dict:
            return {"run": [python, str(scratch / "agent.py"), mode, "{prompt}"], "record": ["stdout"]}

        exists = f'"{python}" -c "import pathlib,sys; sys.exit(not pathlib.Path(\'feature.txt\').exists())"'
        task = {"repo": "project", "commit": "start", "prompt": "add the feature",
                "checks": [{"id": "there", "run": exists},
                           {"id": "readme", "kind": "regression", "run": f'"{python}" -c "open(\'README\')"'}]}
        plan_file = scratch / "plan.json"
        plan_file.write_text(json.dumps({
            "seed": 7, "repeats": 2, "at_once": 3, "limits": {"seconds": 3},
            "tasks": [{**task, "id": "one"}, {**task, "id": "two"}],
            "arms": {"A": arm("says"), "B": arm("works"), "Z": arm("hangs")},
            "comparisons": [{"base": "A", "treat": "B"}], "pilot": {"tasks": 1, "arms": ["A", "B"], "repeats": 1},
        }), encoding="utf-8")
        plan = load(plan_file)

        def copy(_task: dict, the_plan: dict, into: Path) -> None:
            shutil.copytree(the_plan["_base"] / "project", into)

        units = order(plan, False)
        checks.append(("every run once", sorted(units), sorted({*units})))
        checks.append(("runs", len(units), 12))
        first = [u for u in units if u[1] != "Z"]
        checks.append(("the compared arms alternate", all(a[1] != b[1] for a, b in zip(first[:4], first[1:4])), True))
        checks.append(("the first repeat first, the compared arms before the other",
                       [(u[2], u[1] == "Z") for u in units], sorted((u[2], u[1] == "Z") for u in units)))
        checks.append(("the seed keeps the order", order(plan, False), units))
        checks.append(("pilot", sorted(u[1] for u in order(plan, True)), ["A", "B"]))
        quiet: list[str] = []
        chosen = [u for u in units if u[1] != "Z"] + [("one", "Z", 1)]
        code = run_all(plan, chosen, reader=StandIn, prepare=copy, poll=0.05, say=quiet.append)
        rows = {(r["task"], r["arm"], r["repeat"]): r for r in read_results(plan["_out"])}
        checks.append(("exit", code, 0))
        checks.append(("a row a run", len(rows), 9))
        checks.append(("works is accepted", rows["one", "B", 1]["accepted"], True))
        checks.append(("saying done is not", rows["one", "A", 1]["accepted"], False))
        checks.append(("and is a false claim", rows["one", "A", 1]["false_claim"], True))
        checks.append(("the time limit stops", rows["one", "Z", 1]["status"], "timeout"))
        checks.append(("the clone goes", (plan["_work"] / "runs" / "one.B.1" / "clone").exists(), False))
        said = (plan["_work"] / "runs" / "one.B.1" / "stdout").read_text(encoding="utf-8")
        checks.append(("a random first line", json.loads(said)["salted"], True))
        with plan["_out"].open("a", encoding="utf-8") as file:
            file.write('{"task": "one", "arm"')  # a killed runner's half line
        again: list[str] = []
        run_all(plan, chosen, reader=StandIn, prepare=copy, poll=0.05, say=again.append)
        checks.append(("resume runs nothing again", again[0], "9 runs, 9 done before, 0 to go"))
        plan["limits"]["seconds"] = 4
        try:
            run_all(plan, chosen, reader=StandIn, prepare=copy, say=quiet.append)
            refused = False
        except Problem:
            refused = True
        checks.append(("changed limits are refused", refused, True))
        plan["limits"]["total_tokens"] = 1
        capped: list[str] = []
        run_all(plan, units, reader=StandIn, prepare=copy, allow_changed=True, say=capped.append)
        checks.append(("the total stops it", capped[-1].startswith("stopped:"), True))
        meter = supervise([python, "-c", "import time; time.sleep(30)"], cwd=scratch, env=dict(os.environ),
                          out=scratch / "m.log", seconds=20, meter=lambda: 500.0, tokens=100, poll=0.02)
        checks.append(("the token limit stops", meter["why"], "tokens"))

        days = scratch / "ledger"
        days.mkdir()
        for name, why in (("2026-12-24", {}), ("2026-12-25", {"why": "house"})):
            line = {"attempts": 2, "usage": {"input": 10, "output": 5}, **why}
            (days / f"{name}.jsonl").write_text(json.dumps(line) + "\n", encoding="utf-8")
        total = ledger_totals(days, StandIn.weigh)
        checks.append(("a file a day", (total["requests"], total["retries"], total["weighted_tokens"]), (2, 2, 30)))
        checks.append(("the house's part", (total["house_requests"], total["house_tokens"]), (1, 15)))
        refused = scratch / "refused.jsonl"
        last = '{"status": 503, "error": "no room"}'
        refused.write_text(f'{{"status": 200, "usage": {{"input": 7}}}}\n{last}\n', encoding="utf-8")
        checks.append(("the provider's refusal", (refused_last(refused), refused_last(days)), ("503: no room", None)))
        fails = {**arm("says"), "run": [python, "-c", "raise SystemExit(1)"], "ledger": str(refused)}
        small = {**plan, "tasks": [{**task, "id": "one"}], "limits": {"seconds": 5}, "arms": {"A": fails},
                 "_out": scratch / "p.jsonl"}
        run_all(small, [("one", "A", 1)], reader=StandIn, prepare=copy, poll=0.05, say=quiet.append)
        [ended] = read_results(small["_out"])
        checks.append(("it is run again, and counted", (ended["status"], ended["ended_by_provider"], ended["lost_tokens"]),
                       ("provider", 3, 14)))
        state = scratch / "windows.json"
        reading = [python, "-c", f"print(open(r'{state}').read())"]
        state.write_text(json.dumps({"week": {"pct": 90, "resets": time.time() + 90_000}}), encoding="utf-8")
        heard: list[str] = []
        kept = {**small, "room": {"read": reading, "at_most": {"week": 80}}, "_out": scratch / "r.jsonl"}
        run_all(kept, [("one", "A", 1)], reader=StandIn, prepare=copy, poll=0.05, say=heard.append)
        checks.append(("no room for days stops it and runs nothing", (heard[-1][:8], read_results(kept["_out"])), ("stopped:", [])))
        slept: list[float] = []

        def opens(seconds: float) -> None:
            slept.append(seconds)
            state.write_text(json.dumps({"week": {"pct": 2, "resets": 0}}), encoding="utf-8")
            room.read_at = 0.0

        room = Room(kept, heard.append, opens)
        state.write_text(json.dumps({"week": {"pct": 90, "resets": time.time() + 60}}), encoding="utf-8")
        checks.append(("a near reset is waited for", (room.wait(), len(slept), 50 < slept[0] <= 60), (True, 1, True)))
        checks.append(("what cannot be read is no room", Room({"room": {"read": ["no-such-program"], "at_most": {}}}).until() > 0, True))
        checks.append(("nor is a window that is not named", Room({"room": {**kept["room"], "at_most": {"day": 1}}}).until() > 0, True))
        cut = {**arm("works"), "ledger": str(scratch / "cut.jsonl"), "go_on": arm("works")["run"]}
        cut["run"] = [python, "-c", f"open(r'{scratch / 'cut.jsonl'}', 'w').write('{last}'); raise SystemExit(1)"]
        taken = run_one({**kept, "arms": {"A": cut}}, ("one", "A", 1), reader=StandIn, prepare=copy, poll=0.05, room=room)
        checks.append(("a run that was cut short is taken up", (taken["taken_up"], taken["accepted"], taken["status"]),
                       (1, True, "done")))
        checks.append(("no ledger is not zero", ledger_totals(scratch / "none", StandIn.weigh), None))
        marks = scratch / "marks"
        touch = f'"{python}" -c "import pathlib; pathlib.Path(r\'{marks}\').open(\'a\').write(\'s\')"'
        note = [python, "-c", f"import pathlib; pathlib.Path(r'{marks}').open('a').write('b')"]
        chain = {"repo": "project", "commit": "start", "id": "chain", "kind": "chain",
                 "steps": [{"prompt": "one", "checks": task["checks"]}, {"prompt": "two", "checks": task["checks"]}]}
        small = {**plan, "tasks": [chain], "limits": {"seconds": 5},
                 "arms": {"B": {**arm("works"), "setup": [touch], "between": note}}}
        told = run_one(small, ("chain", "B", 1), reader=StandIn, prepare=copy, poll=0.05)
        checks.append(("a chain is accepted", told["accepted"], True))
        checks.append(("set up once, and once between", marks.read_text(encoding="utf-8"), "sb"))
        (scratch / "left.json").write_text('{"standing_still_ms": 1200, "asks": [1]}', encoding="utf-8")
        sleeps = f'"{python}" -c "import time; time.sleep(0.6)"'
        lone = {**task, "id": "lone", "checks": [*task["checks"], *({"id": f"slow{n}", "run": sleeps} for n in range(4))],
                "arm": {"A": {**arm("works"), "notes": str(scratch / "left.json")}}}
        small = {**plan, "tasks": [lone], "limits": {"seconds": 5}, "checks_at_once": 6, "arms": {"A": arm("says")}}
        began = time.monotonic()
        at_once = run_checks(lone["checks"][2:], small, scratch, scratch, "w")
        checks.append(("checks run together", (set(at_once.values()), time.monotonic() - began < 2.0), ({True}, True)))
        own = run_one(small, ("lone", "A", 1), reader=StandIn, prepare=copy, poll=0.05)
        cleaned = {**lone, "id": "cleaned", "restore": ["echo back > packages"],
                   "checks": [{"id": "packages", "run": f'"{python}" -c "open(\'packages\')"'}]}
        small = {**small, "tasks": [cleaned]}
        whole = run_one(small, ("cleaned", "A", 1), reader=StandIn, prepare=copy, poll=0.05)
        checks.append(("what a run cleaned away is put back before the checks", whole["accepted"], True))
        checks.append(("a task's own arm and its notes", (own["accepted"], own["standing_still_ms"]), (True, 1200)))

        def row(task_: str, arm_: str, repeat: int, tokens: float, ok: bool, **more) -> dict:
            return {"task": task_, "arm": arm_, "repeat": repeat, "kind": "paired", "status": "done",
                    "weighted_tokens": tokens, "model_calls": 10 if arm_ == "A" else 6, "accepted": ok,
                    "false_claim": not ok, "calls_per_turn": 1.0 if arm_ == "A" else 1.8, **more}

        made = [row(t, a, r, {"A": 100.0, "B": 60.0}[a] * (1 + n / 10), True)
                for n, t in enumerate("pqrs") for a in "AB" for r in (1, 2)]
        found = {v["h"]: v["verdict"] for v in verdicts(made, "A", "B")}
        checks.append(("cheaper holds", (found["H1"], found["H2"], found["H3"]), ("holds", "holds", "holds")))
        checks.append(("nothing to halve", found["H4"], "undecided"))
        checks.append(("no long run", (found["H5"], found["H6"], found["H7"]), ("undecided",) * 3))
        dear = [{**r, "weighted_tokens": 100.0} for r in made]
        checks.append(("not cheaper fails", verdicts(dear, "A", "B")[0]["verdict"], "fails"))
        noisy = [{**r, "weighted_tokens": r["weighted_tokens"] * (3 if r["task"] == "p" and r["arm"] == "B" else 1)}
                 for r in made]
        checks.append(("a wide interval decides nothing", verdicts(noisy, "A", "B")[0]["verdict"], "undecided"))
        only = verdicts([r for r in made if r["arm"] == "B"], "A", "B")
        checks.append(("an arm that has not run decides nothing", {v["verdict"] for v in only}, {"undecided"}))
        checks.append(("one task has no interval", interval([0.5]), None))
        checks.append(("equal ratios", [round(x, 6) for x in interval([0.5, 0.5])], [0.5, 0.5]))
        checks.append(("the report", "| H1 |" in report(plan, made), True))
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
    failed = [(name, have, want) for name, have, want in checks if have != want]
    for name, have, want in failed:
        print(f"  FAIL {name}: got {have!r}, want {want!r}")
    print(f"harness.py self-test: {len(checks) - len(failed)} of {len(checks)} checks hold")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
