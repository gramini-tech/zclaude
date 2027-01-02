#!/bin/sh
# Nothing here needs Node (owner, 26 Dec 2026 and 1 Jan 2027): no program, script, hook or instruction runs it or its package
# managers, and the only package.json is the one VS Code reads. JavaScript that has to be checked runs on what VS
# Code carries (scripts/vscode-js.sh). `--self-test` plants a line and must see it.
set -eu
# Backquotes are looked for, never run.
# shellcheck disable=SC2016
if [ "${1:-}" = --self-test ]; then
  for line in 'node build.js' '  npx --yes tool' 'run `npm install` once' 'command -v node'; do
    printf '%s\n' "$line" | sh "$0" --lines >/dev/null && echo "it does not see: $line" && exit 1
  done
  printf '%s\n' 'const http = require("node:http");' 'the root node of a tree' | sh "$0" --lines ||
    { echo "it refuses what is no use of Node" && exit 1; }
  exit 0
fi
# shellcheck disable=SC2016
uses='(^|[`;&|(]|command -v|exec|env|run) *(node|npm|npx|yarn|pnpm|corepack)( |`|$)'
if [ "${1:-}" = --lines ]; then
  if grep -E "$uses"; then exit 1; fi
  exit 0
fi
found=$(
  git ls-files | grep -E '(^|/)(package(-lock)?\.json|yarn\.lock|pnpm-lock\.yaml|\.nvmrc)$' |
    grep -v '^extension/package\.json$' || true
  git grep -nIE "$uses" -- install scripts .githooks containers docs README.md CLAUDE.md extension site index.html \
    rust/build.rs rust/build ':!scripts/no-node.sh' || true
  # A program started from Rust.
  git grep -nE 'Command::new\("(node|npm|npx)"|npm install -g' -- rust/src || true
)
[ -z "$found" ] && exit 0
printf '%s\n' "$found"
echo "the lines above need Node; nothing here may"
exit 1
