#!/bin/sh
# The two checks of the JavaScript here (the extension, which runs in VS Code, and the console, which runs in a
# browser), on the runtime and the TypeScript that VS Code itself carries. Nothing else is installed for it.
#
#   scripts/vscode-js.sh check            types, unknown names and unused ones
#   scripts/vscode-js.sh test [file...]   the tests in test/, or those named
#
# CDECK_VSCODE names the program of another editor of that kind.
set -eu
cd "$(dirname "$0")/.."
for editor in "${CDECK_VSCODE:-}" \
  "/Applications/Visual Studio Code.app/Contents/MacOS/Code" \
  "$HOME/Applications/Visual Studio Code.app/Contents/MacOS/Code" \
  /usr/share/code/code /opt/visual-studio-code/code; do
  [ -x "$editor" ] && break
done
if [ ! -x "$editor" ]; then
  echo "vscode-js: no VS Code found; name its program in CDECK_VSCODE" >&2
  exit 1
fi
export ELECTRON_RUN_AS_NODE=1
case "${1:-}" in
  check) exec "$editor" scripts/check-js.cjs ;;
  test)
    shift
    [ $# -gt 0 ] || set -- test/*.test.js
    exec "$editor" --test "$@"
    ;;
  *)
    sed -n '2,8p' "$0"
    exit 2
    ;;
esac
