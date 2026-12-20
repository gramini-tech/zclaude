#!/bin/sh
# Written by zclaude. Starts claude on the account `zclaude use` chose; `zclaude setup shims --remove` removes it.
if [ -e '/h/.zclaude/off' ] && [ -x "$1" ]; then exec "$@"; fi
node='/opt/node/bin/node'
entry='/opt/zclaude/bin/zclaude.js'
if [ -x "$node" ] && [ -f "$entry" ]; then exec "$node" "$entry" exec --wrapper -- "$@"; fi
exec '/opt/zclaude/zclaude' exec --wrapper -- "$@"
