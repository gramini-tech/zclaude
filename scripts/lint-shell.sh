#!/bin/sh
# Lints the installer, the hook and the repository scripts with ShellCheck; skipped with a notice where ShellCheck
# is not installed.
if command -v shellcheck >/dev/null 2>&1; then
  shellcheck install .githooks/pre-commit scripts/*.sh
else
  echo "shellcheck not installed; skipping shell lint (brew install shellcheck)" >&2
fi
