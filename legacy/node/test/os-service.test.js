// The service managers zclaude asks to run its jobs. Nothing here reaches a
// real launchctl or systemctl: PATH holds stub scripts that log their
// arguments and fail on demand, and `execFile` resolves commands through the
// env it is given.

import assert from "node:assert/strict";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, beforeEach, describe, it } from "node:test";

import { PLIST_DTD, hasSystemd, launchdDomain, loadAgent, run, unloadAgent } from "../src/os-service.js";

const home = await mkdtemp(join(tmpdir(), "zclaude-os-service-"));
const bin = join(home, "stubs");
const log = join(home, "calls.log");
await mkdir(bin, { recursive: true });
// A stub fails when its arguments contain STUB_FAIL, which is how a test makes
// `bootstrap` or `--version` refuse.
for (const name of ["launchctl", "systemctl", "failing"]) {
  const body =
    name === "failing"
      ? 'echo "out" ; echo "err" >&2 ; exit 3'
      : `echo "${name} $@" >> "${log}"\n[ -n "$STUB_FAIL" ] && case "$*" in *"$STUB_FAIL"*) echo "refused: $*" >&2; exit 1;; esac\nexit 0`;
  await writeFile(join(bin, name), `#!/bin/sh\n${body}\n`);
  await chmod(join(bin, name), 0o755);
}
const env = { HOME: home, PATH: bin };

after(async () => {
  await rm(home, { recursive: true, force: true });
});
beforeEach(async () => {
  await rm(log, { force: true });
});
const calls = async () => (await readFile(log, "utf8").catch(() => "")).split("\n").filter(Boolean);

describe("run", () => {
  it("never throws: a command that fails is data", async () => {
    const result = await run("failing", [], { env });
    assert.deepEqual(result, { ok: false, code: 3, stdout: "out\n", stderr: "err\n" });
  });

  it("reports a command that does not exist as not ok", async () => {
    const result = await run("no-such-service-manager", [], { env });
    assert.equal(result.ok, false);
    assert.equal(result.code, "ENOENT");
  });

  it("resolves the command through the env it is given", async () => {
    assert.equal((await run("launchctl", ["list"], { env })).ok, true);
    assert.deepEqual(await calls(), ["launchctl list"]);
  });
});

describe("hasSystemd", () => {
  it("is true when `systemctl --user --version` works, false when it does not", async () => {
    assert.equal(await hasSystemd(env), true);
    assert.deepEqual(await calls(), ["systemctl --user --version"]);
    assert.equal(await hasSystemd({ ...env, STUB_FAIL: "--version" }), false);
    assert.equal(await hasSystemd({ HOME: home, PATH: "" }), false, "no systemctl at all");
  });
});

describe("launchd", () => {
  it("names the user's GUI session domain", () => {
    assert.match(launchdDomain(), /^gui\/\d+$/u);
  });

  it("loadAgent boots out whatever was loaded, then bootstraps the plist", async () => {
    const loaded = await loadAgent("com.x.y", "/p/x.plist", { env });
    assert.deepEqual(loaded, { ok: true, detail: null });
    assert.deepEqual(await calls(), [
      `launchctl bootout ${launchdDomain()}/com.x.y`,
      `launchctl bootstrap ${launchdDomain()} /p/x.plist`,
    ]);
  });

  it("loadAgent tries a bootstrap again while launchd is still booting the old job out (error 5)", async () => {
    // Refuses the first two bootstraps the way launchd does in that window, then loads.
    const count = join(home, "bootstraps");
    const busy = join(home, "busy-bin");
    await mkdir(busy, { recursive: true });
    await writeFile(
      join(busy, "launchctl"),
      `#!/bin/sh\nPATH=/usr/bin:/bin\necho "launchctl $@" >> "${log}"\ncase "$1" in bootstrap) n=$(cat "${count}" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "${count}"; if [ $n -le 2 ]; then echo "Bootstrap failed: 5: Input/output error" >&2; exit 5; fi;; esac\nexit 0\n`,
    );
    await chmod(join(busy, "launchctl"), 0o755);
    const loaded = await loadAgent("com.x.y", "/p/x.plist", { env: { ...env, PATH: busy }, retryMs: 1 });
    assert.deepEqual(loaded, { ok: true, detail: null });
    assert.equal((await calls()).filter((line) => line.startsWith("launchctl bootstrap")).length, 3);
  });

  it("loadAgent reports what bootstrap said when it fails, and tries nothing else", async () => {
    const failed = await loadAgent("com.x.y", "/p/x.plist", { env: { ...env, STUB_FAIL: "bootstrap" } });
    assert.equal(failed.ok, false);
    assert.match(failed.detail, /refused: bootstrap/u);
    assert.ok(
      (await calls()).every((call) => !call.includes(" load ")),
      "no launchctl load",
    );
  });

  it("unloadAgent boots out, and never throws when it was not loaded", async () => {
    await unloadAgent("com.x.y", { env: { ...env, STUB_FAIL: "com.x.y" } });
    assert.deepEqual(await calls(), [`launchctl bootout ${launchdDomain()}/com.x.y`]);
  });
});

const DTD = ["http:", "//www.apple.com/DTDs/PropertyList-1.0.dtd"].join("");

describe("PLIST_DTD", () => {
  it("is the exact identifier launchd expects", () => {
    assert.equal(PLIST_DTD, DTD);
  });
});
