#!/bin/sh
# clippy on the crate as Windows would build it, on a machine that is no Windows. Nothing is linked, so the C
# code of the dependencies goes through a compiler that writes empty files; the Rust code is checked in full.
# Without the target (`rustup target add x86_64-pc-windows-msvc`) it says so and passes.
set -eu
cd "$(dirname "$0")/.."
target=x86_64-pc-windows-msvc
if ! rustup target list --installed 2>/dev/null | grep -qx "$target"; then
  echo "windows-check: $target is not installed; skipped" >&2
  exit 0
fi
tools="$PWD/rust/target/empty-compiler"
mkdir -p "$tools"
for name in clang-cl llvm-lib; do
  cp scripts/empty-compiler.py "$tools/$name"
  chmod +x "$tools/$name"
done
export CC_x86_64_pc_windows_msvc="$tools/clang-cl" CXX_x86_64_pc_windows_msvc="$tools/clang-cl"
export AR_x86_64_pc_windows_msvc="$tools/llvm-lib" AWS_LC_SYS_PREBUILT_NASM=1
cargo clippy --manifest-path rust/Cargo.toml --target "$target" --lib --bins --quiet -- -D warnings
# Helpers of tests that run on Unix alone are no finding here.
cargo clippy --manifest-path rust/Cargo.toml --target "$target" --all-targets --quiet -- \
  -D warnings -A dead_code -A unused_imports
