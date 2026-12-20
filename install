#!/usr/bin/env bash
# zclaude installer for a fresh machine (macOS or Linux, arm64 or x86_64).
#
#   curl -fsSL https://gramini-tech.github.io/zclaude/install | bash
#
# zclaude is one binary. What this does, in order:
#   1. Downloads the binary for this platform from the GitHub release and
#      refuses it unless its SHA-256 is the one in the release's SHA256SUMS.
#      No runtime and no build tools are needed.
#   2. Puts it at ~/.zclaude/bin/zclaude (a temporary file, then one rename) and
#      runs `zclaude self install`, which links it onto PATH.
#   3. Puts the claude shims in (`zclaude setup shims`), unless the kill switch
#      is off or you removed them yourself.
#   4. Installs Claude Code with Anthropic's installer if `claude` is missing.
#   5. Offers the VS Code status bar item and the background token renewal when
#      there is a terminal to ask on, and installs them without asking when
#      there is not.
#   6. Runs `zclaude setup services`: the daemon, kept running by launchd or systemd.
#
# Where the release comes from, first match wins:
#   ZCLAUDE_INSTALL_SOURCE    a local directory holding the binary and SHA256SUMS (offline
#                             installs; the output directory of scripts/release-rust.sh)
#   ZCLAUDE_INSTALL_BASE_URL  a URL under which both files can be fetched
#   gh                        the GitHub CLI, when installed and signed in (private repository)
#   GH_TOKEN / GITHUB_TOKEN   the GitHub API with that token
#   otherwise                 the public download address of the release
#
# Knobs (environment variables):
#   ZCLAUDE_INSTALL_REF         the release tag to install, such as v0.7.0 (default: the latest)
#   ZCLAUDE_INSTALL_NO_CLAUDE   set to 1 to skip installing Claude Code
#   ZCLAUDE_INSTALL_NO_RC       set to 1 to leave shell rc files alone
#   ZCLAUDE_INSTALL_NO_VSIX     set to 1 to skip the VS Code status bar item
#   ZCLAUDE_INSTALL_NO_RENEW    set to 1 to skip the background token renewal
#   ZCLAUDE_INSTALL_NO_SERVICES set to 1 to skip `zclaude setup services`
#   ZCLAUDE_HOME                where zclaude keeps everything (default ~/.zclaude)
#   ZCLAUDE_NO_KEYCHAIN         set to 1 to leave the macOS Keychain items alone
#
# Windows: this script is for macOS and Linux. There, download
# zclaude-x86_64-pc-windows-msvc.exe from the release and put it on PATH.
#
#   install.sh --uninstall [--keep-config]   runs `zclaude self uninstall`, which removes
#                                             everything zclaude put on the machine.
set -euo pipefail

REPO="gramini-tech/zclaude"
ZCLAUDE_HOME="${ZCLAUDE_HOME:-$HOME/.zclaude}"
BIN_DIR="$ZCLAUDE_HOME/bin"
BIN="$BIN_DIR/zclaude"
TAG="${ZCLAUDE_INSTALL_REF:-}"
TOKEN="${GH_TOKEN:-${GITHUB_TOKEN:-}}"

if [ -t 2 ] && [ -z "${NO_COLOR:-}" ]; then
  C_INFO=$'\033[36m'; C_OK=$'\033[32m'; C_WARN=$'\033[33m'; C_ERR=$'\033[31m'; C_RESET=$'\033[0m'
else
  C_INFO=""; C_OK=""; C_WARN=""; C_ERR=""; C_RESET=""
fi
info() { printf '%s·%s %s\n' "$C_INFO" "$C_RESET" "$*" >&2; }
ok() { printf '%s✓%s %s\n' "$C_OK" "$C_RESET" "$*" >&2; }
warn() { printf '%s!%s %s\n' "$C_WARN" "$C_RESET" "$*" >&2; }
die() { printf '%s✗%s %s\n' "$C_ERR" "$C_RESET" "$*" >&2; exit 1; }

# ---------------------------------------------------------------- uninstall
# zclaude removes itself: every profile's login, its services, the claude shims,
# the editor item, the binary, this command's link and PATH line.
if [ "${1:-}" = "--uninstall" ]; then
  [ -x "$BIN" ] || die "No zclaude installation in $BIN_DIR to remove."
  shift
  exec "$BIN" self uninstall "$@"
fi
[ -z "${1:-}" ] || die "Unknown argument: $1 (only --uninstall [--keep-config] is supported)"

# ----------------------------------------------------------------- platform
case "$(uname -s)" in
  Darwin) OS=apple-darwin ;;
  Linux) OS=unknown-linux-musl ;;
  *) die "Unsupported OS: $(uname -s). zclaude runs on macOS and Linux; on Windows download zclaude-x86_64-pc-windows-msvc.exe from github.com/$REPO/releases." ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) CPU=aarch64 ;;
  x86_64 | amd64) CPU=x86_64 ;;
  *) die "Unsupported CPU architecture: $(uname -m)." ;;
esac
ASSET="zclaude-$CPU-$OS"

sha256_of() {
  if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  elif command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else die "Neither shasum nor sha256sum is available to verify the download."; fi
}

WORK="$(mktemp -d "${TMPDIR:-/tmp}/zclaude-install.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# --------------------------------------------------------------------- fetch
# fetch_via_api NAME DEST: an asset by its API address, for a private repository and a token.
fetch_via_api() {
  local name="$1" dest="$2" release url
  if [ -n "$TAG" ]; then
    release="https://api.github.com/repos/$REPO/releases/tags/$TAG"
  else
    release="https://api.github.com/repos/$REPO/releases/latest"
  fi
  curl -fsSL -H "Authorization: Bearer $TOKEN" -H "Accept: application/vnd.github+json" "$release" -o "$WORK/release.json" \
    || die "Could not look up the release on GitHub."
  # In the API's JSON an asset's "url" comes right before its "name".
  url="$(grep -oE '"url": ?"[^"]*/releases/assets/[0-9]+", ?"id": ?[0-9]+, ?"node_id": ?"[^"]*", ?"name": ?"'"$name"'"' "$WORK/release.json" \
    | head -n 1 | sed -E 's/^"url": ?"([^"]*)".*/\1/')"
  [ -n "$url" ] || die "The release has no asset named $name."
  curl -fsSL -H "Authorization: Bearer $TOKEN" -H "Accept: application/octet-stream" "$url" -o "$dest" \
    || die "Could not download $name."
}

# fetch NAME DEST
fetch() {
  local name="$1" dest="$2" url
  if [ -n "${ZCLAUDE_INSTALL_SOURCE:-}" ]; then
    [ -f "$ZCLAUDE_INSTALL_SOURCE/$name" ] || die "$ZCLAUDE_INSTALL_SOURCE has no $name."
    cp "$ZCLAUDE_INSTALL_SOURCE/$name" "$dest"
  elif [ -n "${ZCLAUDE_INSTALL_BASE_URL:-}" ]; then
    url="${ZCLAUDE_INSTALL_BASE_URL%/}/$name"
    curl -fsSL "$url" -o "$dest" || die "Could not download $url."
  elif command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    local args=(release download)
    [ -n "$TAG" ] && args+=("$TAG")
    gh "${args[@]}" -R "$REPO" -p "$name" -D "$WORK/gh" --clobber >/dev/null || die "gh could not download $name."
    mv "$WORK/gh/$name" "$dest"
  elif [ -n "$TOKEN" ]; then
    fetch_via_api "$name" "$dest"
  else
    if [ -n "$TAG" ]; then url="https://github.com/$REPO/releases/download/$TAG/$name"
    else url="https://github.com/$REPO/releases/latest/download/$name"; fi
    curl -fsSL "$url" -o "$dest" || die "Could not download $url. If the repository is private, sign in with gh or set GH_TOKEN."
  fi
}

if [ -z "${ZCLAUDE_INSTALL_SOURCE:-}" ] && ! command -v curl >/dev/null 2>&1; then die "'curl' is required but not installed."; fi
mkdir -p "$WORK/gh"

if [ -n "${ZCLAUDE_INSTALL_SOURCE:-}" ]; then
  info "Installing zclaude from $ZCLAUDE_INSTALL_SOURCE ($ASSET)"
else
  info "Downloading $ASSET${TAG:+ ($TAG)} from github.com/$REPO"
fi
fetch "$ASSET" "$WORK/$ASSET"
fetch SHA256SUMS "$WORK/SHA256SUMS"

WANT="$(awk -v name="$ASSET" '{ f = $2; sub(/^\*/, "", f); if (f == name) { print $1; exit } }' "$WORK/SHA256SUMS")"
[ -n "$WANT" ] || die "SHA256SUMS does not list $ASSET, so it cannot be verified; refusing to install."
GOT="$(sha256_of "$WORK/$ASSET")"
[ "$GOT" = "$WANT" ] || die "Checksum mismatch for $ASSET (expected $WANT, got $GOT); refusing to install."
ok "Checksum verified ($ASSET)"

# ------------------------------------------------------------------ install
chmod 755 "$WORK/$ASSET"
"$WORK/$ASSET" --version >/dev/null 2>&1 || die "The downloaded binary does not run on this machine."
mkdir -p "$BIN_DIR"
mv "$WORK/$ASSET" "$BIN_DIR/.zclaude-install.$$"
mv -f "$BIN_DIR/.zclaude-install.$$" "$BIN"
ok "$("$BIN" --version | head -n 1) installed at $BIN"

"$BIN" self install || warn "Could not put zclaude on PATH. Run: $BIN self install"

# -------------------------------------------------------------------- shims
# Every install puts them in. They stay out when the kill switch is off, or when
# `zclaude setup shims --remove` recorded that they were taken out on purpose.
if [ -e "$ZCLAUDE_HOME/off" ]; then
  info "zclaude is off (the kill switch); the claude shims stay out."
elif grep -qs '"shimsDeclined": *true' "$ZCLAUDE_HOME/state.json"; then
  info "You removed the claude shims; they stay out. Put them back with: zclaude setup shims"
else
  "$BIN" setup shims || warn "The claude shims were not written. Try: zclaude setup shims"
fi

# --------------------------------------------------------------- claude code
if command -v claude >/dev/null 2>&1 || [ -x "$HOME/.local/bin/claude" ]; then
  ok "Claude Code found: $(command -v claude || echo "$HOME/.local/bin/claude")"
elif [ -n "${ZCLAUDE_INSTALL_NO_CLAUDE:-}" ]; then
  warn "Skipping Claude Code (ZCLAUDE_INSTALL_NO_CLAUDE is set). zclaude needs it: https://claude.ai/install.sh"
else
  info "Claude Code not found; running Anthropic's installer (https://claude.ai/install.sh)"
  curl -fsSL https://claude.ai/install.sh | bash || warn "Claude Code's installer did not finish. Install it later with: curl -fsSL https://claude.ai/install.sh | bash"
fi

# ------------------------------------------------------------------- extras
# Ask when there is a terminal to ask on; install silently when there is not.
# `curl | bash` puts the script itself on stdin, so reading there would eat the
# rest of it, which is exactly the case where no answer is possible anyway.
ask_yes() {
  local answer
  [ -t 0 ] || return 0
  printf '%s·%s %s [Y/n] ' "$C_INFO" "$C_RESET" "$1" >&2
  read -r answer || return 0
  case "$answer" in
    [nN]*) return 1 ;;
    *) return 0 ;;
  esac
}

# Every VS Code-shaped editor's CLI on this machine. PATH first, then the
# standard install locations, because a GUI install does not put `code` on PATH
# until you ask it to.
find_editors() {
  local id candidate app
  for id in code code-insiders cursor windsurf codium; do
    case "$id" in
      code) app="Visual Studio Code" ;;
      code-insiders) app="Visual Studio Code - Insiders" ;;
      cursor) app="Cursor" ;;
      windsurf) app="Windsurf" ;;
      *) app="VSCodium" ;;
    esac
    if command -v "$id" >/dev/null 2>&1; then
      command -v "$id"
      continue
    fi
    for candidate in \
      "/Applications/$app.app/Contents/Resources/app/bin/$id" \
      "$HOME/Applications/$app.app/Contents/Resources/app/bin/$id" \
      "/usr/share/$id/bin/$id" \
      "/usr/bin/$id" \
      "/snap/bin/$id" \
      "$HOME/.local/bin/$id"; do
      if [ -x "$candidate" ]; then
        printf '%s\n' "$candidate"
        break
      fi
    done
  done
}

if [ -n "${ZCLAUDE_INSTALL_NO_VSIX:-}" ]; then
  info "Skipping the VS Code status bar item (ZCLAUDE_INSTALL_NO_VSIX is set)."
elif [ -n "$(find_editors)" ]; then
  if ask_yes "Install the zclaude status bar item into VS Code?"; then
    "$BIN" setup editor || warn "The VS Code item did not install. Try: zclaude setup editor"
  else
    info "Skipped it. Add it later with: zclaude setup editor"
  fi
fi

# Only worth offering when there is an Anthropic profile to keep alive, which a
# fresh machine does not have yet.
if [ -n "${ZCLAUDE_INSTALL_NO_RENEW:-}" ]; then
  info "Skipping the background token renewal (ZCLAUDE_INSTALL_NO_RENEW is set)."
elif "$BIN" account list --json 2>/dev/null | grep -q '"provider": *"anthropic"'; then
  if ask_yes "Keep each profile's Claude Code login refreshed in the background?"; then
    "$BIN" setup renewal || warn "The renewal job did not install. Try: zclaude setup renewal"
  else
    info "Skipped it. Set it up later with: zclaude setup renewal"
  fi
fi

# ----------------------------------------------------------------- services
# The daemon serves the API every client reads (the CLI, the editor item and the
# web console) and routes when routing is on. On a machine that already had it,
# this rewrites its service file for the binary just installed.
if [ -n "${ZCLAUDE_INSTALL_NO_SERVICES:-}" ]; then
  info "Skipping the daemon (ZCLAUDE_INSTALL_NO_SERVICES is set). Start it later with: zclaude setup services"
else
  "$BIN" setup services || warn "The daemon's service did not install. Try: zclaude setup services"
fi

# ------------------------------------------------------------------- verify
if ! "$BIN" --version >/dev/null 2>&1; then
  die "zclaude was installed but '$BIN --version' failed. Run it with --verbose to see why."
fi
if command -v zclaude >/dev/null 2>&1 && [ "$(command -v zclaude)" != "$BIN" ]; then
  ok "Ready. Run: zclaude"
else
  ok "Ready. Run it now with $BIN, or open a new terminal and type zclaude."
fi
