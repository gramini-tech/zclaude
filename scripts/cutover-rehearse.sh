#!/bin/sh
# Rehearse scripts/cutover.sh --apply, then its rollback, on a scratch HOME shaped like this machine's Node install.
# launchctl, crontab and every editor CLI are recorders on PATH; the recorder's launchctl starts the router from the
# plist's own argv (as launchd would) on port 34399, so the live Node router on 34317 is never touched.
#   sh scripts/cutover-rehearse.sh <zclaude binary>   (scratch runs land in tmp/cutover-rehearsal/)
set -eu
binary=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
repo=$(cd "$(dirname "$0")/.." && pwd)
real="$HOME"
S="$repo/tmp/cutover-rehearsal/run-$(date -u +%H%M%S)"
H="$S/home"
Z="$H/.zclaude"
mkdir -p "$S/fakebin" "$Z/bin" "$Z/profiles/work/home" "$H/.local/bin" "$H/Library/LaunchAgents" "$H/.claude"
log="$S/recorded.log"
: >"$log"

# The Node install as it is here (code, plists, shims, link), paths moved under the scratch home.
rsync -a --exclude node_modules "$real/.zclaude/app/" "$Z/app/"
ln -s "$real/.zclaude/app/node_modules" "$Z/app/node_modules"
for f in "$real"/Library/LaunchAgents/com.zclaude.*.plist; do sed "s#$real#$H#g" "$f" >"$H/Library/LaunchAgents/$(basename "$f")"; done
for f in claude claude-vscode-wrapper; do sed "s#$real#$H#g" "$real/.zclaude/bin/$f" >"$Z/bin/$f"; chmod +x "$Z/bin/$f"; done
ln -s "$Z/app/zclaude" "$H/.local/bin/zclaude"
for v in 0.15.2 0.16.0; do mkdir -p "$H/.vscode/extensions/gramini-labs.zclaude-$v"; done
python3 - "$real/.zclaude/router.json" "$Z/router.json" <<'PY'
import json,sys
t=json.load(open(sys.argv[1])); t["port"]=34399; json.dump(t,open(sys.argv[2],"w"),indent=2)
PY
printf 'ZCLAUDE_LISTEN=local\n' >"$Z/settings"
cat >"$Z/profiles.json" <<JSON
{"version":1,"profiles":{"work":{"name":"work","provider":"anthropic","dir":"$Z/profiles/work/home","share":{"config":true,"history":true},"createdAt":"2026-12-20T09:00:00.000Z","account":null}}}
JSON

# Recorders.
cat >"$S/fakebin/launchctl" <<SH
#!/bin/sh
echo "launchctl \$*" >>"$log"
case "\$1" in
bootstrap)
  case "\$3" in *com.zclaude.router*.plist)
    python3 - "\$3" "$S/router.pid" <<'PY'
import plistlib,subprocess,sys,os
p=plistlib.load(open(sys.argv[1],"rb"))
env={**os.environ,**p.get("EnvironmentVariables",{})}
out=open(p.get("StandardErrorPath","/dev/null"),"a") if p.get("StandardErrorPath") else subprocess.DEVNULL
proc=subprocess.Popen(p["ProgramArguments"],env=env,stdout=subprocess.DEVNULL,stderr=out,start_new_session=True)
open(sys.argv[2],"w").write(str(proc.pid))
PY
  ;; esac ;;
bootout)
  case "\$2" in *com.zclaude.router*) [ -f "$S/router.pid" ] && kill "\$(cat "$S/router.pid")" 2>/dev/null; rm -f "$S/router.pid"; sleep 0.3 ;; esac ;;
print) exit 113 ;;
esac
exit 0
SH
cat >"$S/fakebin/crontab" <<SH
#!/bin/sh
echo "crontab \$*" >>"$log"; [ "\$1" = "-l" ] && { echo "no crontab for user" >&2; exit 1; }; cat >/dev/null; exit 0
SH
for e in code code-insiders cursor windsurf codium; do
  cat >"$S/fakebin/$e" <<SH
#!/bin/sh
echo "$e \$*" >>"$log"; exit 0
SH
done
chmod +x "$S/fakebin"/*

export HOME="$H" PATH="$S/fakebin:$H/.local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin" ZCLAUDE_NO_KEYCHAIN=1 ZCLAUDE_LOG=off
unset ZCLAUDE_HOME CLAUDE_CONFIG_DIR
echo "== scratch: $S"
set +e
sh "$repo/scripts/cutover.sh" "$binary" --apply >"$S/cutover.out" 2>&1
echo "cutover exit=$?"
set -e
echo "== after cut-over"
find "$Z" -mindepth 1 -maxdepth 1 -exec basename {} \; | sort | tr "\n" " "; echo
readlink "$H/.local/bin/zclaude"
grep -h -A3 ProgramArguments "$H"/Library/LaunchAgents/com.zclaude.*.plist | grep string | sort | uniq -c
head -3 "$Z/bin/claude" 2>/dev/null || echo "no claude shim (removed: not in use here)"
ls "$H/.vscode/extensions" 2>/dev/null
grep -c zclaude "$H/.zshrc" 2>/dev/null || echo "no .zshrc line"
curl -fsS -m 2 http://127.0.0.1:34399/__zclaude/healthz | head -c 200; echo
echo "== recorded"; cat "$log"
echo "== rollback"
keep=$(sed -n 's/^   rollback: sh \(.*\)\/rollback.sh$/\1/p' "$S/cutover.out" | head -1)
sh "$keep/rollback.sh" >"$S/rollback.out" 2>&1; echo "rollback exit=$?"
find "$Z" -mindepth 1 -maxdepth 1 -exec basename {} \; | sort | tr "\n" " "; echo
readlink "$H/.local/bin/zclaude"
grep -h -A3 ProgramArguments "$H"/Library/LaunchAgents/com.zclaude.*.plist | grep string | sort | uniq -c
[ -f "$S/router.pid" ] && echo "router after rollback: pid $(cat "$S/router.pid") (the Node app, from the restored plist)"
