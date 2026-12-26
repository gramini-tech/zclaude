#!/usr/bin/env bash
# Build the cdeck release binaries this machine can build, into one output
# directory, with a SHA256SUMS file, and print the `gh release create` command.
# It builds locally and never publishes, uploads or tags anything.
#
#   scripts/release-rust.sh [--out DIR] [--version X.Y.Z]
#
# A release is a tag with one binary per platform named cdeck-<target>
# (.exe on Windows) and SHA256SUMS in `sha256sum` format; `cdeck self update`
# reads exactly that. Targets and what each needs on this machine:
#   aarch64-apple-darwin, x86_64-apple-darwin   a macOS host and the rustup target
#   x86_64-unknown-linux-musl, aarch64-unknown-linux-musl
#                                               the rustup target and cargo-zigbuild (with zig)
#   x86_64-pc-windows-msvc                      the rustup target and cargo-xwin, or a Windows host
# A target that cannot be built here is skipped and named; run the script on a
# machine that can build it, into the same --out directory, and the sums cover all.
#
# One shared cargo target directory (rust/target, or CARGO_TARGET_DIR) serves
# every build, so a rerun is incremental; only the finished binaries are copied out.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUST_DIR="$ROOT/rust"
REPO="gramini-tech/zclaude"
TARGETS=(
  aarch64-apple-darwin
  x86_64-apple-darwin
  x86_64-unknown-linux-musl
  aarch64-unknown-linux-musl
  x86_64-pc-windows-msvc
)

die() { printf 'release-rust: %s\n' "$*" >&2; exit 1; }
note() { printf 'release-rust: %s\n' "$*" >&2; }

VERSION=""
OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --out) [ $# -ge 2 ] || die "--out needs a directory"; OUT="$2"; shift 2 ;;
    --version) [ $# -ge 2 ] || die "--version needs a number"; VERSION="$2"; shift 2 ;;
    -h | --help) sed -n '2,18p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

if [ -z "$VERSION" ]; then
  VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$RUST_DIR/Cargo.toml" | head -n 1)"
fi
[ -n "$VERSION" ] || die "could not read the version from rust/Cargo.toml"
TAG="v$VERSION"
OUT="${OUT:-$ROOT/tmp/release-rust/$TAG}"
mkdir -p "$OUT"

command -v cargo >/dev/null 2>&1 || die "cargo is required"
command -v node >/dev/null 2>&1 || die "node is required to check the packaged extension"
node "$ROOT/scripts/build-extension.js" --check >&2 || die "the packaged extension is not the one in extension/"
HOST="$(rustc -vV | sed -n 's/^host: //p')"
INSTALLED="$(rustup target list --installed 2>/dev/null || printf '%s\n' "$HOST")"

has_target() { printf '%s\n' "$INSTALLED" | grep -qx "$1"; }

# The cargo subcommand that builds $1 on this machine; when none does, the reason on stderr.
builder_for() {
  local target="$1"
  case "$target" in
    *-apple-darwin)
      if [ "$(uname -s)" = "Darwin" ]; then echo "build"; return 0; fi
      echo "needs a macOS host" >&2; return 1 ;;
    *-linux-musl)
      if [ "$target" = "$HOST" ]; then echo "build"; return 0; fi
      if command -v cargo-zigbuild >/dev/null 2>&1 && command -v zig >/dev/null 2>&1; then echo "zigbuild"; return 0; fi
      echo "needs cargo-zigbuild and zig" >&2; return 1 ;;
    *-windows-msvc)
      if [ "$target" = "$HOST" ]; then echo "build"; return 0; fi
      if command -v cargo-xwin >/dev/null 2>&1; then echo "xwin build"; return 0; fi
      echo "needs cargo-xwin or a Windows host" >&2; return 1 ;;
  esac
  echo "unknown target" >&2; return 1
}

sha256_of() {
  if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  else sha256sum "$1" | cut -d' ' -f1; fi
}

built=()
skipped=()
for target in "${TARGETS[@]}"; do
  if ! has_target "$target"; then
    skipped+=("$target (rustup target add $target)")
    continue
  fi
  if ! how="$(builder_for "$target" 2>&1)"; then
    skipped+=("$target ($how)")
    continue
  fi
  note "building $target ($how)"
  read -r -a cargo_cmd <<<"$how"
  (cd "$RUST_DIR" && cargo "${cargo_cmd[@]}" --release --locked -p cdeck --target "$target")
  suffix=""
  case "$target" in *windows*) suffix=".exe" ;; esac
  produced="${CARGO_TARGET_DIR:-$RUST_DIR/target}/$target/release/cdeck$suffix"
  [ -f "$produced" ] || die "cargo did not produce $produced"
  asset="cdeck-$target$suffix"
  cp "$produced" "$OUT/$asset"
  chmod 755 "$OUT/$asset"
  case "$target" in
    *-apple-darwin) codesign --force --sign - "$OUT/$asset" >/dev/null 2>&1 || note "could not ad-hoc sign $asset" ;;
  esac
  if [ "$target" = "$HOST" ]; then
    reported="$("$OUT/$asset" --version | head -n 1)"
    [ "$reported" = "cdeck $VERSION" ] || die "$asset reports \"$reported\", expected \"cdeck $VERSION\": the tag and the binary's version must agree"
  fi
  built+=("$asset")
done

[ "${#built[@]}" -gt 0 ] || die "nothing could be built on this machine (${skipped[*]:-no targets})"

: >"$OUT/SHA256SUMS"
for file in "$OUT"/cdeck-*; do
  printf '%s  %s\n' "$(sha256_of "$file")" "$(basename "$file")" >>"$OUT/SHA256SUMS"
done

note "built in $OUT:"
for asset in "${built[@]}"; do note "  $asset"; done
for entry in ${skipped[@]+"${skipped[@]}"}; do note "skipped: $entry"; done
if [ "${#skipped[@]}" -gt 0 ]; then
  note "a release missing a platform leaves that platform without an update; build the rest elsewhere into the same --out first"
fi

printf '\n# Not run. Review the files, then publish with:\n'
printf 'gh release create %q --repo %s --title %q --generate-notes %q/cdeck-* %q/SHA256SUMS\n' \
  "$TAG" "$REPO" "cdeck $VERSION" "$OUT" "$OUT"
