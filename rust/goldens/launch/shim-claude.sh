#!/bin/sh
# Written by cdeck. Starts claude on the account `cdeck use` chose; `cdeck setup shims --remove` removes it.
node='/opt/node/bin/node'
entry='/opt/cdeck/bin/cdeck.js'
table='/h/.cdeck/launch.env'
slow() {
  if [ -x "$node" ] && [ -f "$entry" ]; then exec "$node" "$entry" exec -- "$@"; fi
  exec '/opt/cdeck/cdeck' exec -- "$@"
}
if [ -e '/h/.cdeck/off' ]; then
  set -f; zc_ifs=$IFS; IFS=:
  for zc_dir in $PATH; do
    if [ -n "$zc_dir" ] && [ -x "$zc_dir/claude" ] && [ ! -d "$zc_dir/claude" ] && ! [ "$zc_dir/claude" -ef "$0" ]; then
      IFS=$zc_ifs; set +f; exec "$zc_dir/claude" "$@"
    fi
  done
  IFS=$zc_ifs; set +f; slow "$@"
fi
if [ -n "$CDECK_EXEC_DEPTH$ANTHROPIC_CUSTOM_HEADERS$HTTPS_PROXY$https_proxy$HTTP_PROXY$http_proxy" ] || [ ! -r "$table" ] || [ -e .cdeck/env ]; then slow "$@"; fi
. "$table"
[ "$ZC_V" = 1 ] || slow "$@"
if [ -n "$CLAUDE_CONFIG_DIR" ]; then exec "$ZC_CLAUDE" "$@"; fi
cd -P . 2>/dev/null || :
zc_pin "$PWD"
name=$pin
[ -n "$name" ] || name=$ZC_ACTIVE
if [ "$name" = auto ]; then
  name=$ZC_AUTO
  [ -n "$name" ] || slow "$@"
  if [ "$ZC_ROUTED" != 1 ] && [ $(( $(date +%s) - ZC_AUTO_AT )) -ge 300 ]; then slow "$@"; fi
fi
zc_profile "$name" || slow "$@"
if [ "$ZC_ROUTED" = 1 ]; then
  kill -0 "$ZC_ROUTER_PID" 2>/dev/null || slow "$@"
  ANTHROPIC_BASE_URL=$ZC_BASE_URL
  ANTHROPIC_CUSTOM_HEADERS="x-cdeck-token: $ZC_TOKEN
x-cdeck-profile: $name"
  CDECK_ROUTER=$ZC_PORT
  ENABLE_TOOL_SEARCH=true
  export ANTHROPIC_BASE_URL ANTHROPIC_CUSTOM_HEADERS CDECK_ROUTER ENABLE_TOOL_SEARCH
fi
CDECK_EXEC_DEPTH=1
export CDECK_EXEC_DEPTH
if [ -n "$dir" ]; then CLAUDE_CONFIG_DIR=$dir; export CLAUDE_CONFIG_DIR; fi
if [ -n "$settings" ]; then exec "$ZC_CLAUDE" --settings "$settings" "$@"; fi
exec "$ZC_CLAUDE" "$@"
