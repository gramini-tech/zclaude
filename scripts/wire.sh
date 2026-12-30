#!/bin/sh
# Make rust/src/wire/made.rs from rust/proto/cdeck.proto; `check` only says whether it was forgotten.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
proto=$root/rust/proto/cdeck.proto
made=$root/rust/src/wire/made.rs
if [ "${1:-}" = check ]; then
    if command -v sha256sum >/dev/null; then hash=$(sha256sum "$proto"); else hash=$(shasum -a 256 "$proto"); fi
    head -1 "$made" | grep -q "${hash%% *}" && exit 0
    echo "rust/proto/cdeck.proto changed and rust/src/wire/made.rs did not: run sh scripts/wire.sh" >&2
    exit 1
fi
cd "$root/scripts/wire"
CARGO_TARGET_DIR=$root/rust/target cargo run --quiet --locked -- "$proto" "$made"
rustfmt --edition 2024 "$made"
