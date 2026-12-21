#!/bin/sh
# Replace the Node zclaude on this machine with the Rust binary, keeping every profile, token and login
# (tmp/plans/cutover-runbook.md). Prints each step and changes nothing unless --apply is given.
#
#   scripts/cutover.sh <release-binary> [--apply]
#
# Before any change it saves the rollback (the Node app as a tarball, the four launchd plists, the two shims, the
# CLI link) into tmp/cutover/<stamp>/ with a rollback.sh beside it. It stops at the first failed step and prints
# how to roll back. Keychain items, ~/.claude and the files under ~/.zclaude other than app/ are never touched.
set -eu

binary="${1:-}"
apply=0
[ "${2:-}" = "--apply" ] && apply=1
if [ -z "$binary" ] || [ ! -x "$binary" ]; then
  echo "usage: scripts/cutover.sh <release-binary> [--apply]" >&2
  exit 2
fi

home_dir="${HOME:?}"
zhome="${ZCLAUDE_HOME:-$home_dir/.zclaude}"
agents="$home_dir/Library/LaunchAgents"
repo=$(cd "$(dirname "$0")/.." && pwd)
stamp=$(date -u +%Y%m%dT%H%M%SZ)
keep="$repo/tmp/cutover/$stamp"
installed="$zhome/bin/zclaude"

step() {
  printf '\n== %s\n' "$1"
}

run() {
  printf '   $ %s\n' "$*"
  if [ "$apply" -eq 1 ]; then
    "$@" || {
      echo "!! failed: $*" >&2
      echo "!! roll back with: sh $keep/rollback.sh" >&2
      exit 1
    }
  fi
}

step "0. preconditions"
version=$("$binary" --version | head -1)
echo "   binary: $binary ($version)"
case "$version" in zclaude*) ;; *)
  echo "!! $binary does not answer as zclaude" >&2
  exit 1
  ;;
esac
[ -d "$zhome/app" ] || echo "   no Node app at $zhome/app (already cut over?)"
live=0
for record in "$zhome"/sessions/*.json; do
  [ -f "$record" ] || continue
  pid=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("pid") or 0)' "$record")
  if [ "$pid" -gt 0 ] && kill -0 "$pid" 2>/dev/null; then live=$((live + 1)); fi
done
echo "   live Claude Code sessions: $live (the router restarts once in step 3; a streaming reply is cut)"
[ "$apply" -eq 1 ] || echo "   dry run: nothing below is executed (add --apply)"

step "1. save the rollback in $keep"
run mkdir -p "$keep/plists" "$keep/shims"
[ -d "$zhome/app" ] && run tar czf "$keep/node-app.tgz" -C "$zhome" app
for label in router sync keys renew; do
  plist="$agents/com.zclaude.$label.plist"
  [ -f "$plist" ] && run cp -p "$plist" "$keep/plists/"
done
for shim in claude claude-vscode-wrapper; do
  [ -f "$zhome/bin/$shim" ] && run cp -p "$zhome/bin/$shim" "$keep/shims/"
done
link_target=$(readlink "$home_dir/.local/bin/zclaude" 2>/dev/null || true)
if [ "$apply" -eq 1 ]; then
  cat >"$keep/rollback.sh" <<ROLLBACK
#!/bin/sh
# Put the Node zclaude back as it was at $stamp. The kept files are Node's formats, so nothing else changes.
set -eu
launchctl bootout gui/\$(id -u)/com.zclaude.router 2>/dev/null || true
launchctl bootout gui/\$(id -u)/com.zclaude.sync 2>/dev/null || true
launchctl bootout gui/\$(id -u)/com.zclaude.keys 2>/dev/null || true
launchctl bootout gui/\$(id -u)/com.zclaude.renew 2>/dev/null || true
[ -f "$keep/node-app.tgz" ] && tar xzf "$keep/node-app.tgz" -C "$zhome"
cp -p "$keep"/plists/*.plist "$agents/"
cp -p "$keep"/shims/* "$zhome/bin/"
rm -f "$installed"
[ -n "$link_target" ] && ln -sfn "$link_target" "$home_dir/.local/bin/zclaude"
for plist in "$keep"/plists/*.plist; do launchctl bootstrap gui/\$(id -u) "\$plist"; done
echo "Node zclaude restored; check with: zclaude router status"
ROLLBACK
  chmod +x "$keep/rollback.sh"
fi
echo "   rollback: sh $keep/rollback.sh"

step "2. install the binary (copies to $installed, relinks ~/.local/bin/zclaude)"
run "$binary" self install

step "3. services: every service Node ran re-pointed at the Rust binary (same labels), and the renewal schedule"
# `setup services` alone installs only the router; a Node sync or keys job left behind would point into app/,
# which step 5 removes, and launchd would restart it in a loop.
for name in router sync keys; do
  if [ -f "$agents/com.zclaude.$name.plist" ] || [ "$name" = router ]; then
    run "$installed" setup services "$name"
  fi
done
run "$installed" setup renewal

step "4. shims and the editor item, as this machine uses them now"
# The shims send a plain `claude` through zclaude only when a PATH line or an editor's process wrapper points at
# them. Where neither does, the Node shim files are inert and would point at the app step 5 deletes: they go, and
# nothing starts sending `claude` through zclaude that did not before.
shims_used=0
for rc in "$home_dir/.zshrc" "$home_dir/.bashrc"; do
  [ -f "$rc" ] && grep -q 'zclaude: claude follows' "$rc" && shims_used=1
done
for settings in "$home_dir/Library/Application Support"/*/User/settings.json "$home_dir/.config"/*/User/settings.json; do
  [ -f "$settings" ] && grep -q 'claudeCode.claudeProcessWrapper' "$settings" && shims_used=1
done
if [ "$shims_used" -eq 1 ]; then
  run "$installed" setup shims
else
  echo "   the shims are not in use here (no PATH line, no editor wrapper): the Node shim files are removed"
  run "$installed" setup shims --remove
fi
run "$installed" setup editor

step "5. remove the Node install"
[ -d "$zhome/app" ] && run rm -rf "$zhome/app"
current=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$repo/extension/package.json")
for dir in "$home_dir"/.vscode/extensions/gramini-labs.zclaude-*; do
  [ -d "$dir" ] || continue
  [ "${dir##*-}" = "$current" ] || run rm -rf "$dir"
done

step "6. verify"
run "$installed" self doctor
if [ "$apply" -eq 1 ]; then
  pid=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["pid"])' "$zhome/router/router.json")
  port=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["port"])' "$zhome/router/router.json")
  served_by=$(ps -o comm= -p "$pid")
  echo "   router pid $pid runs $served_by"
  [ "$served_by" = "$installed" ] || {
    echo "!! the router is not the Rust binary" >&2
    exit 1
  }
  curl -fsS "http://127.0.0.1:$port/__zclaude/healthz" >/dev/null && echo "   healthz ok on $port"
fi
run "$installed" router status
run "$installed" use
run "$installed" sync status
echo
echo "Done. Monitor for 48 h (runbook step 8); roll back with: sh $keep/rollback.sh"
