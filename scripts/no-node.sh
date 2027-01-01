#!/bin/sh
# Nothing that runs needs Node (owner, 26 Dec 2026 and 1 Jan 2027): no program, hook or instruction runs it or its
# package managers. `ui/`, the browser deck, is built with it by scripts/ui.sh, on the machine that puts it on line.
# Other JavaScript is checked on what VS Code carries (scripts/vscode-js.sh). `--self-test` plants lines and files
# and must see them.
set -eu
# Backquotes are looked for, never run.
# shellcheck disable=SC2016
if [ "${1:-}" = --self-test ]; then
  for line in 'node build.js' '  npx --yes tool' 'run `npm install` once' 'command -v node'; do
    printf '%s\n' "$line" | sh "$0" --lines >/dev/null && echo "it does not see: $line" && exit 1
  done
  printf '%s\n' 'const http = require("node:http");' 'the root node of a tree' | sh "$0" --lines ||
    { echo "it refuses what is no use of Node" && exit 1; }
  printf '%s\n' extension/package.json ui/package.json ui/apps/deck/package.json ui/pnpm-lock.yaml | sh "$0" --files ||
    { echo "it refuses what ui/ is built from" && exit 1; }
  for file in package.json site/package.json rust/ui/package.json; do
    printf '%s\n' "$file" | sh "$0" --files >/dev/null && echo "it does not see: $file" && exit 1
  done
  exit 0
fi
# The files of Node's that stand outside of where they may.
strays() { grep -E '(^|/)(package(-lock)?\.json|yarn\.lock|pnpm-lock\.yaml|\.nvmrc)$' | grep -vE '^(extension/package\.json$|ui/)'; }
if [ "${1:-}" = --files ]; then
  if strays; then exit 1; fi
  exit 0
fi
# shellcheck disable=SC2016
uses='(^|[`;&|(]|command -v|exec|env|run) *(node|npm|npx|yarn|pnpm|corepack)( |`|$)'
if [ "${1:-}" = --lines ]; then
  if grep -E "$uses"; then exit 1; fi
  exit 0
fi
found=$(
  git ls-files | strays || true
  git grep -nIE "$uses" -- install scripts .githooks containers docs README.md CLAUDE.md extension site index.html \
    rust/build.rs rust/build ':!scripts/no-node.sh' ':!scripts/ui.sh' || true
  # A program started from Rust.
  git grep -nE 'Command::new\("(node|npm|npx)"|npm install -g' -- rust/src || true
)
[ -z "$found" ] && exit 0
printf '%s\n' "$found"
echo "the lines above need Node; only ui/ may, through scripts/ui.sh"
exit 1
