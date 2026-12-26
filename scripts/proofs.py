#!/usr/bin/env python3
"""What no test can show: Kani proves the `#[kani::proof]` functions of the crate for every input, and Miri runs the
one crate with `unsafe` in it (rust/win) and finds undefined behaviour. The push hook runs it when either has changed.

    python3 scripts/proofs.py             every proof and Miri, side by side: about a minute
    python3 scripts/proofs.py selftest    plant a fault for each tool and see it caught

Kani serves arithmetic and the scanning of bytes. Where text is parsed or collected it does not come to an end: there a
test that goes through every short input does the work (`nothing_typed_is_lost_whatever_it_is` in host/keys.rs).
The rest of the crate forbids `unsafe`, and Miri cannot run the C code of its cryptography, so Miri stays with rust/win.
"""

import concurrent.futures
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

RUST = pathlib.Path(__file__).resolve().parent.parent / "rust"
KANI = "0.69.0"
NIGHTLY = "nightly-2026-12-26"
WINDOWS = "x86_64-pc-windows-msvc"
GET_KANI = f"cargo install --locked kani-verifier@{KANI} && cargo kani setup"
GET_MIRI = f"rustup toolchain install {NIGHTLY} --profile minimal -c miri,rust-src -t {WINDOWS}"


def run(arguments, cwd):
    """What a tool said, and whether it was content."""
    env = {**os.environ, "CARGO_TARGET_DIR": str(RUST / "target"), "MIRIFLAGS": "-Zmiri-disable-isolation"}
    try:
        done = subprocess.run(arguments, cwd=cwd, env=env, capture_output=True, text=True, encoding="utf-8", timeout=400)
    except FileNotFoundError as missing:
        return False, f"{missing.filename} is missing"
    except subprocess.TimeoutExpired:
        return False, f"{' '.join(arguments)} did not end in 400 s"
    return done.returncode == 0, done.stdout + done.stderr


def kani():
    fine, said = run(["cargo", "kani", "--version"], RUST)
    if not fine or KANI not in said:
        return [f"Kani {KANI} is not here: {GET_KANI}"]
    written = sum(path.read_text(encoding="utf-8").count("#[kani::proof]") for path in (RUST / "src").rglob("*.rs"))
    fine, said = run(["cargo", "kani", "--lib", "-Z", "unstable-options", "--harness-timeout", "60s", "-j", "6",
                      "--output-format", "terse"], RUST)
    held = re.search(r"Complete - (\d+) successfully verified harnesses, 0 failures", said)
    if fine and held and int(held[1]) == written > 0:
        return []
    failed = re.findall(r"^Verification failed for - .*|^.*Failed Checks: .*|^error.*", said, re.MULTILINE)
    return failed or [f"Kani did not prove the {written} proofs:\n{said[-1500:]}"]


def miri(crate=RUST / "win"):
    fine, said = run(["cargo", f"+{NIGHTLY}", "miri", "--version"], RUST)
    if not fine:
        return [f"Miri is not here: {GET_MIRI}"]
    fine, said = run(["cargo", f"+{NIGHTLY}", "miri", "test", "--locked", "--lib", "--target", WINDOWS], crate)
    ran = re.search(r"test result: ok\. (\d+) passed", said)
    if fine and ran and int(ran[1]) > 0:
        return []
    return re.findall(r"^error: .*", said, re.MULTILINE) or [f"Miri ran no test:\n{said[-1500:]}"]


def both(jobs):
    with concurrent.futures.ThreadPoolExecutor() as pool:
        return [found for one in [pool.submit(job) for job in jobs] for found in one.result()]


KANI_FAULT = """
#[kani::proof]
fn a_sum_fits() {
    let (a, b): (u8, u8) = kani::any();
    assert!(u16::from(a) + u16::from(b) < 510);
}
"""
MIRI_FAULT = """
#[cfg(test)]
mod planted {
    #[test]
    fn nobody_wrote_it() {
        let info: u32 = unsafe { std::mem::MaybeUninit::uninit().assume_init() };
        assert!(info < 1 || info > 0);
    }
}
"""


def selftest():
    with tempfile.TemporaryDirectory() as folder:
        folder = pathlib.Path(folder)
        (folder / "planted.rs").write_text(KANI_FAULT, encoding="utf-8")
        # Always in one place: a build runs again in the folder that it was made in.
        crate = RUST / "target" / "planted-win"
        shutil.copytree(RUST / "win", crate, dirs_exist_ok=True)
        # Under its own name: in the shared build folder a copy would count as the crate itself, built already.
        for name in ("Cargo.toml", "Cargo.lock"):
            text = (crate / name).read_text(encoding="utf-8")
            (crate / name).write_text(text.replace('"cdeck-win"', '"cdeck-win-planted"'), encoding="utf-8")
        with open(crate / "src" / "lib.rs", "a", encoding="utf-8") as source:
            source.write(MIRI_FAULT)

        def missed_by_kani():
            _, said = run(["kani", "planted.rs"], folder)
            return [] if "VERIFICATION:- FAILED" in said else [f"Kani missed the sum of 255 and 255:\n{said[-800:]}"]

        def missed_by_miri():
            found = miri(crate)
            caught = any("Undefined Behavior" in line for line in found)
            return [] if caught else [f"Miri missed the memory that nobody wrote: {found}"]

        return both([missed_by_kani, missed_by_miri])


def main():
    if sys.argv[1:] not in ([], ["selftest"]):
        sys.exit(__doc__)
    found = selftest() if sys.argv[1:] else both([kani, miri])
    for line in found:
        print(f"proofs: {line}", file=sys.stderr)
    if not found:
        print("both planted faults are caught" if sys.argv[1:] else "every proof holds")
    sys.exit(bool(found))


if __name__ == "__main__":
    main()
