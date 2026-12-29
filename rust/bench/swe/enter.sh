#!/bin/bash
# Inside a task's container: starts the relay and a cdeck router of its own, then the command. The login in here is made
# up; the way outside puts the real one's place in. $BENCH holds the programs (read only), $STATE this run's folders, and
# $MODELS are the exact models that their families' words stand for.
set -e
image="$HOME"
export HOME="$STATE/home" CDECK_HOME="$STATE/cdeck" CLAUDE_CONFIG_DIR="$STATE/claude" PATH="$BENCH/bin:$PATH"
export CDECK_NO_UPDATE_CHECK=1 CDECK_NO_KEYCHAIN=1 DISABLE_AUTOUPDATER=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1
export IS_SANDBOX=1 CDECK_UPSTREAM_ANTHROPIC=http://127.0.0.1:34590
mkdir -p "$HOME"
# The image's own home holds the task's toolchains and caches: commands find them where they look.
for entry in "$image"/* "$image"/.[!.]*; do
  name=$(basename "$entry")
  case $name in .profile | .bash* | .claude* | .cdeck) continue ;; esac
  [ -e "$entry" ] && [ ! -e "$HOME/$name" ] && ln -s "$entry" "$HOME/$name"
done
[ -e "$HOME/.claude" ] || ln -s "$STATE/person" "$HOME/.claude"
for model in $MODELS; do
  family=$(echo "$model" | cut -d- -f2 | tr a-z A-Z)
  echo "export ANTHROPIC_DEFAULT_${family}_MODEL=$model" >>"$HOME/.profile"
done
if command -v git >/dev/null; then
  git config --global --get user.email >/dev/null 2>&1 || {
    git config --global user.email agent@example.com
    git config --global user.name agent
  }
  git config --global --add safe.directory '*'
fi
# A slim image has no root certificates, and the programs of the system then reach no address.
if [ ! -s /etc/ssl/certs/ca-certificates.crt ] && [ ! -s /etc/pki/tls/certs/ca-bundle.crt ]; then
  export SSL_CERT_FILE="$BENCH/roots.crt"
fi
relay 34590 "$BENCH/way/way.sock" >>"$STATE/relay.log" 2>&1 &
env -u CLAUDE_CONFIG_DIR cdeck router serve >>"$STATE/daemon.log" 2>&1 &
i=0
until (exec 3<>/dev/tcp/127.0.0.1/34317) 2>/dev/null || [ "$i" -ge 100 ]; do
  i=$((i + 1))
  sleep 0.1
done
env -u CLAUDE_CONFIG_DIR cdeck router on --yes >>"$STATE/daemon.log" 2>&1
# The browser that a person adds by one command, where the container reaches the network.
env -u CLAUDE_CONFIG_DIR timeout 60 cdeck setup mcp add browser >>"$STATE/daemon.log" 2>&1 || true
exec env -u CLAUDE_CONFIG_DIR "$@"
