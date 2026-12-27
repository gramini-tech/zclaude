#!/usr/bin/env python3
"""How often each rule of `cdeck slop` speaks up about commits that people made.

    python3 rust/bench/clean.py --cdeck BIN --until 2020-12-31 [--each N] [--show KIND] REPOSITORY...

A commit's message stands for the request. Take histories from before models wrote code: whatever is
found there is a false alarm, or a thing that people do too. A rule that speaks up in more than one
commit in fifty has no place among those that hold a commit back. `--show KIND` prints what was found
of one kind, with its commit.
"""

import argparse
import collections
import concurrent.futures
import json
import pathlib
import subprocess

MESSAGE_CUT = 4000


def git(repository, *arguments):
    done = subprocess.run(["git", "-C", repository, *arguments], capture_output=True, text=True, errors="replace")
    return done.stdout


def judged(job):
    cdeck, repository, commit = job
    message = git(repository, "log", "-1", "--format=%B", commit)[:MESSAGE_CUT]
    done = subprocess.run([cdeck, "slop", commit, "--json", "--for", message], cwd=repository, capture_output=True,
                          text=True, errors="replace", timeout=300)
    if done.returncode not in (0, 1) or done.stderr.strip():
        return job, None
    return job, [json.loads(line) for line in done.stdout.splitlines()]


def commits(repository, until, each):
    listed = git(repository, "rev-list", "--no-merges", f"--until={until}", "HEAD").split()
    return listed[::each]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repositories", nargs="+")
    parser.add_argument("--cdeck", default="cdeck")
    parser.add_argument("--until", required=True)
    parser.add_argument("--each", type=int, default=1)
    parser.add_argument("--show")
    options = parser.parse_args()
    jobs = [(options.cdeck, repository, commit) for repository in options.repositories
            for commit in commits(repository, options.until, options.each)]
    alarms, broken, any_at_all = collections.Counter(), 0, 0
    with concurrent.futures.ThreadPoolExecutor() as pool:
        for (_, repository, commit), found in pool.map(judged, jobs):
            if found is None:
                broken += 1
                continue
            any_at_all += bool(found)
            alarms.update({(one["rule"], one["kind"]) for one in found})
            for one in found:
                if options.show in (one["kind"], "all"):
                    print(pathlib.Path(repository).name, commit[:9], f"{one['path']}:{one['line']}", one["what"])
    print(f"{len(jobs)} commits, {broken} not judged, {any_at_all / max(1, len(jobs)):.1%} with something against them")
    for (rule, kind), count in alarms.most_common():
        print(f"{count / len(jobs):7.2%} {count:5d}  {rule}  {kind}")


if __name__ == "__main__":
    main()
