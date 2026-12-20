#!/bin/sh
# Owner, 20 Dec 2026: "there can be only 1 binary for testing the whole app". The Rust workspace may hold exactly
# one target that builds a test binary (the library's), no doctests and no tests/*.rs files: every other target
# must say `test = false`. Prints the offenders and fails when that does not hold.
set -eu
manifest="${1:-rust/Cargo.toml}"
cargo metadata --manifest-path "$manifest" --no-deps --format-version 1 | python3 -c '
import json, sys
meta = json.load(sys.stdin)
targets = [(p["name"], t["name"], t["kind"][0], t.get("test", True), t.get("doctest", False))
           for p in meta["packages"] for t in p["targets"]]
tested = [t for t in targets if t[3]]
doctests = [t for t in targets if t[4]]
if len(tested) == 1 and not doctests:
    sys.exit(0)
for package, name, kind, test, doctest in targets:
    if test or doctest:
        flags = ", ".join(f for f, on in (("test", test), ("doctest", doctest)) if on)
        print(f"  {package}: {kind} target {name} builds a test binary ({flags})")
print(f"{len(tested)} test binaries and {len(doctests)} doctest targets: the app has exactly one (the library), set test = false / doctest = false on the rest")
sys.exit(1)
'
