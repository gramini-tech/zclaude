#!/bin/sh
# Make rust/src/wire/made.rs from rust/proto/cdeck.proto. `page <out.ts> <call>` makes the messages of one call for a
# page in TypeScript. `check [file]` says whether one of them, or made.rs itself, was forgotten after a change.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
proto=$root/rust/proto/cdeck.proto
made=$root/rust/src/wire/made.rs
makes() {
    cd "$root/scripts/wire"
    CARGO_TARGET_DIR=$root/rust/target cargo run --quiet --locked -- "$proto" "$@"
}
case "${1:-}" in
check)
    one=${2:-$made}
    if command -v sha256sum >/dev/null; then hash=$(sha256sum "$proto"); else hash=$(shasum -a 256 "$proto"); fi
    head -1 "$one" | grep -q "${hash%% *}" && exit 0
    echo "rust/proto/cdeck.proto changed and $one did not: make it anew with sh scripts/wire.sh" >&2
    exit 1
    ;;
page) makes "$2" "$3" ;;
*)
    makes "$made"
    rustfmt --edition 2024 "$made"
    ;;
esac
