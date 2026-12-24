#!/bin/sh
# Written by cdeck. Starts claude on the account `cdeck use` chose; `cdeck setup shims --remove` removes it.
if [ -e '/h/.cdeck/off' ] && [ -x "$1" ]; then exec "$@"; fi
node='/opt/node/bin/node'
entry='/opt/cdeck/bin/cdeck.js'
if [ -x "$node" ] && [ -f "$entry" ]; then exec "$node" "$entry" exec --wrapper -- "$@"; fi
exec '/opt/cdeck/cdeck' exec --wrapper -- "$@"
