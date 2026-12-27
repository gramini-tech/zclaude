#!/bin/sh
# What is about to be committed, judged by cdeck itself: `slop.sh staged`, or `slop.sh message <file>`. It asks the
# cdeck that this machine runs, since building one for every commit would take longer than all other checks together.
# One from before `slop` says so and holds nothing back. `--self-test` commits a planted breach to a scratch
# repository and must be stopped.
set -eu
cdeck=$(command -v cdeck || true)
[ -n "$cdeck" ] || cdeck="$HOME/.cdeck/bin/cdeck"
if ! "$cdeck" help 2>/dev/null | grep -q 'cdeck slop'; then
  echo "not judged by \`cdeck slop\`: the cdeck on this machine does not know it yet" >&2
  exit 0
fi
if [ "${1:-}" = --self-test ]; then
  scratch=$(mktemp -d)
  trap 'rm -rf "$scratch"' EXIT
  cd "$scratch"
  git init -q
  printf 'def f():\n    # Added to fix the bug\n    return 1\n' >a.py
  git add a.py
  if "$cdeck" slop staged >/dev/null; then
    echo "it lets a planted breach pass"
    exit 1
  fi
  exit 0
fi
"$cdeck" slop "$@"
