#!/usr/bin/env python3
"""What `cdeck slop` holds against the runs of a benchmark job: each run's files before and after, from Native's log.

    python3 slop.py --cdeck BIN [--show] JOB_FOLDER...

The files that a run touched become a small repository of two commits, and the request is the run's first message.
Names are therefore counted in those files alone, so `unused` is left out of the sum.
"""

import argparse
import collections
import json
import pathlib
import subprocess
import tempfile

OUTSIDE = {"unused", "a setting unasked"}


def log_of(trial):
    logs = sorted(trial.glob("agent/sessions/*/log.jsonl"), key=lambda path: path.stat().st_size)
    return logs[-1] if logs else None


def bytes_of(state, piles):
    if isinstance(state, dict) and "kept" in state:
        kept = piles / state["kept"]
        return kept.read_bytes() if kept.exists() else None
    return None


def files_of(log):
    """First state before and last state after of every file, and the request."""
    before, after, asked = {}, {}, ""
    for line in log.read_text(errors="replace").splitlines():
        event = json.loads(line)
        if not asked and event.get("event") == "said":
            asked = " ".join(block.get("text", "") for block in event.get("content", []))
        for touched in event.get("touched", []):
            before.setdefault(touched["path"], touched["before"])
            after[touched["path"]] = touched["after"]
    return before, after, asked


def commit(folder, states, piles):
    for path, state in states.items():
        at = folder / path
        content = bytes_of(state, piles)
        if content is None:
            at.unlink(missing_ok=True)
        else:
            at.parent.mkdir(parents=True, exist_ok=True)
            at.write_bytes(content)
    git = ["git", "-C", str(folder), "-c", "user.name=bench", "-c", "user.email=bench@invalid"]
    subprocess.run([*git, "add", "-Af"], check=True)
    subprocess.run([*git, "commit", "-qm", "state", "--allow-empty", "--no-verify"], check=True)


def judged(cdeck, trial):
    log = log_of(trial)
    if log is None:
        return None
    before, after, asked = files_of(log)
    inside = {path for path in after if not path.startswith(("/", ".."))}
    with tempfile.TemporaryDirectory() as made:
        folder = pathlib.Path(made)
        subprocess.run(["git", "init", "-q", made], check=True)
        for states in (before, after):
            commit(folder, {path: states[path] for path in inside}, log.parent / "piles")
        done = subprocess.run([cdeck, "slop", "HEAD", "--json", "--for", asked], cwd=made, capture_output=True, text=True)
        if done.returncode not in (0, 1) or done.stderr.strip():
            raise SystemExit(f"{trial}: not judged: {done.stderr}")
    return [json.loads(line) for line in done.stdout.splitlines()]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("jobs", nargs="+", type=pathlib.Path)
    parser.add_argument("--cdeck", default="cdeck")
    parser.add_argument("--show", action="store_true")
    options = parser.parse_args()
    runs, kinds = 0, collections.Counter()
    for job in options.jobs:
        for trial in sorted(path for path in job.iterdir() if path.is_dir()):
            found = judged(options.cdeck, trial)
            if found is None:
                continue
            runs += 1
            found = [one for one in found if one["kind"] not in OUTSIDE]
            kinds.update({one["kind"] for one in found})
            print(f"{job.name}/{trial.name}: {len(found)}")
            if options.show:
                for one in found:
                    print(f"    {one['path']}:{one['line']} {one['what']} ({one['rule']})")
    print(f"{runs} runs")
    for kind, count in kinds.most_common():
        print(f"{count:4d}  {kind}")


if __name__ == "__main__":
    main()
