#!/usr/bin/env bash
# zclaude installer for the Rust build (macOS or Linux, arm64 or x86_64).
#
#   curl -fsSL https://gramini-tech.github.io/zclaude/install-rust | bash
#
# What it does, in order:
#   1. Fetches the release binary for this platform and its SHA256SUMS, and
#      refuses the binary unless the sum matches. No Node, no build tools.
#   2. Puts it at ~/.zclaude/bin/zclaude (a temporary file, then one rename), and
#      runs `zclaude self install`, which links it onto PATH.
#   3. Installs Claude Code with Anthropic's installer if `claude` is missing.
#   4. Runs `zclaude setup services`: the daemon, kept running by launchd or systemd.
#
# Where the release comes from, first match wins:
#   ZCLAUDE_INSTALL_SOURCE    a local directory holding the release files (offline installs,
#                             or the output directory of scripts/release-rust.sh)
#   ZCLAUDE_INSTALL_BASE_URL  a URL under which <asset> and SHA256SUMS can be fetched
#   gh                        the GitHub CLI, when installed and signed in (private repository)
#   GH_TOKEN / GITHUB_TOKEN   the GitHub API with that token
#   otherwise                 the public download URL of the release
#
# Knobs (environment variables):
#   ZCLAUDE_INSTALL_VERSION    release tag to install, such as v0.7.0 (default: the latest)
#   ZCLAUDE_INSTALL_NO_CLAUDE  set to 1 to skip installing Claude Code
#   ZCLAUDE_INSTALL_NO_RC      set to 1 to leave shell rc files alone
#   ZCLAUDE_INSTALL_NO_SERVICES set to 1 to skip `zclaude setup services`
#
#   rust/install.sh --uninstall [--keep-config]   runs `zclaude self uninstall`
set -euo pipefail

REPO="gramini-tech/zclaude"
ZCLAUDE_HOME="${ZCLAUDE_HOME:-$HOME/.zclaude}"
BIN_DIR="$ZCLAUDE_HOME/bin"
BIN="$BIN_DIR/zclaude"
TAG="${ZCLAUDE_INSTALL_VERSION:-}"

if [ -t 2 ] && [ -z "${NO_COLOR:-}" ]; then
  C_INFO=$'\033[36m'; C_OK=$'\033[32m'; C_WARN=$'\033[33m'; C_ERR=$'\033[31m'; C_RESET=$'\033[0m'
else
  C_INFO=""; C_OK=""; C_WARN=""; C_ERR=""; C_RESET=""
fi
info() { printf '%s·%s %s\n' "$C_INFO" "$C_RESET" "$*" >&2; }
ok() { printf '%s✓%s %s\n' "$C_OK" "$C_RESET" "$*" >&2; }
warn() { printf '%s!%s %s\n' "$C_WARN" "$C_RESET" "$*" >&2; }
die() { printf '%s✗%s %s\n' "$C_ERR" "$C_RESET" "$*" >&2; exit 1; }

if [ "${1:-}" = "--uninstall" ]; then
  [ -x "$BIN" ] || die "No zclaude installation in $BIN_DIR to remove."
  shift
  exec "$BIN" self uninstall "$@"
fi
[ -z "${1:-}" ] || die "Unknown argument: $1 (only --uninstall [--keep-config] is supported)"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/zclaude-install.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# ----------------------------------------------------------------- platform
case "$(uname -s)" in
  Darwin) OS=apple-darwin ;;
  Linux) OS=unknown-linux-musl ;;
  *) die "Unsupported OS: $(uname -s). The installer covers macOS and Linux; on Windows download zclaude-x86_64-pc-windows-msvc.exe from the release." ;;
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

# ------------------------------------------------------------------- fetch
# fetch_via_api NAME DEST: the asset by its API address, for a private repository and a token.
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
  local name="$1" dest="$2"
  if [ -n "${ZCLAUDE_INSTALL_SOURCE:-}" ]; then
    [ -f "$ZCLAUDE_INSTALL_SOURCE/$name" ] || die "$ZCLAUDE_INSTALL_SOURCE has no $name."
    cp "$ZCLAUDE_INSTALL_SOURCE/$name" "$dest"
  elif [ -n "${ZCLAUDE_INSTALL_BASE_URL:-}" ]; then
    curl -fsSL "${ZCLAUDE_INSTALL_BASE_URL%/}/$name" -o "$dest" || die "Could not download $name from $ZCLAUDE_INSTALL_BASE_URL."
  elif command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    local args=(release download)
    [ -n "$TAG" ] && args+=("$TAG")
    gh "${args[@]}" -R "$REPO" -p "$name" -D "$WORK/gh" --clobber >/dev/null || die "gh could not download $name."
    mv "$WORK/gh/$name" "$dest"
  elif [ -n "${TOKEN:-}" ]; then
    fetch_via_api "$name" "$dest"
  else
    local url
    if [ -n "$TAG" ]; then url="https://github.com/$REPO/releases/download/$TAG/$name"
    else url="https://github.com/$REPO/releases/latest/download/$name"; fi
    curl -fsSL "$url" -o "$dest" || die "Could not download $url. If the repository is private, sign in with gh or set GH_TOKEN."
  fi
}

TOKEN="${GH_TOKEN:-${GITHUB_TOKEN:-}}"
if [ -z "${ZCLAUDE_INSTALL_SOURCE:-}" ] && ! command -v curl >/dev/null 2>&1; then die "'curl' is required but not installed."; fi
mkdir -p "$WORK/gh"

info "Fetching $ASSET${TAG:+ ($TAG)}"
fetch "$ASSET" "$WORK/$ASSET"
fetch SHA256SUMS "$WORK/SHA256SUMS"

WANT="$(awk -v name="$ASSET" '{ f = $2; sub(/^\*/, "", f); if (f == name) { print $1; exit } }' "$WORK/SHA256SUMS")"
[ -n "$WANT" ] || die "SHA256SUMS does not list $ASSET, so it cannot be verified; refusing to install."
[ "$(sha256_of "$WORK/$ASSET")" = "$WANT" ] || die "Checksum mismatch for $ASSET; refusing to install."
ok "Checksum verified"

# ------------------------------------------------------------------ install
chmod 755 "$WORK/$ASSET"
"$WORK/$ASSET" --version >/dev/null 2>&1 || die "The downloaded binary does not run on this machine."
mkdir -p "$BIN_DIR"
mv "$WORK/$ASSET" "$BIN_DIR/.zclaude-install.$$"
mv -f "$BIN_DIR/.zclaude-install.$$" "$BIN"
ok "$("$BIN" --version | head -n 1) installed at $BIN"

"$BIN" self install || warn "Could not put zclaude on PATH. Run: $BIN self install"

# --------------------------------------------------------------- claude code
if command -v claude >/dev/null 2>&1 || [ -x "$HOME/.local/bin/claude" ]; then
  ok "Claude Code found: $(command -v claude || echo "$HOME/.local/bin/claude")"
elif [ -n "${ZCLAUDE_INSTALL_NO_CLAUDE:-}" ]; then
  warn "Skipping Claude Code (ZCLAUDE_INSTALL_NO_CLAUDE is set). zclaude needs it: https://claude.ai/install.sh"
else
  info "Claude Code not found; running Anthropic's installer (https://claude.ai/install.sh)"
  curl -fsSL https://claude.ai/install.sh | bash || warn "Claude Code's installer did not finish. Install it later with: curl -fsSL https://claude.ai/install.sh | bash"
fi

# ----------------------------------------------------------------- services
if [ -n "${ZCLAUDE_INSTALL_NO_SERVICES:-}" ]; then
  info "Skipping the daemon (ZCLAUDE_INSTALL_NO_SERVICES is set). Start it later with: zclaude setup services"
else
  "$BIN" setup services || warn "The daemon could not be installed. Run: zclaude setup services"
fi

"$BIN" --version >/dev/null 2>&1 || die "zclaude was installed but '$BIN --version' failed."
ok "Ready. Run: zclaude"
