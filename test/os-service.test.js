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

  it("loadAgent falls back to the legacy load, and reports what bootstrap said when both fail", async () => {
    const legacy = await loadAgent("com.x.y", "/p/x.plist", { env: { ...env, STUB_FAIL: "bootstrap" } });
    assert.deepEqual(legacy, { ok: true, detail: null });
    assert.ok((await calls()).includes("launchctl load -w /p/x.plist"));
    const failed = await loadAgent("com.x.y", "/p/x.plist", { env: { ...env, STUB_FAIL: "/p/x.plist" } });
    assert.equal(failed.ok, false);
    assert.match(failed.detail, /refused: bootstrap/u);
  });

  it("unloadAgent boots out and unloads, and never throws when it was not loaded", async () => {
    await unloadAgent("com.x.y", "/p/x.plist", { env: { ...env, STUB_FAIL: "com.x.y" } });
    assert.deepEqual(await calls(), [`launchctl bootout ${launchdDomain()}/com.x.y`, "launchctl unload /p/x.plist"]);
  });
});

const DTD = ["http:", "//www.apple.com/DTDs/PropertyList-1.0.dtd"].join("");

describe("PLIST_DTD", () => {
  it("is the exact identifier launchd expects", () => {
    assert.equal(PLIST_DTD, DTD);
  });
});
