/* eslint-disable unicorn/no-negated-array-predicate -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// The sync watcher's service: installing it twice never reloads a running one,
// and starts one that exited cleanly (`sync off` then `sync on`). launchctl and
// systemctl are stub scripts on PATH; nothing reaches the real service manager.

import assert from "node:assert/strict";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, beforeEach, describe, it } from "node:test";

import { SYNC_SERVICE } from "../src/sync/service.js";

const home = await mkdtemp(join(tmpdir(), "zclaude-sync-service-"));
const bin = join(home, "stubs");
const callLog = join(home, "calls.log");
await mkdir(bin, { recursive: true });
// `launchctl print` answers with STUB_PRINT, which is how a test says the job is running or not.
for (const name of ["launchctl", "systemctl"]) {
  const body = `echo "${name} $@" >> "${callLog}"\ncase "$*" in *print*) printf '%s' "$STUB_PRINT";; esac\ncase "$*" in *is-active*) [ "$STUB_ACTIVE" = yes ] || exit 3;; esac\nexit 0`;
  await writeFile(join(bin, name), `#!/bin/sh\n${body}\n`);
  await chmod(join(bin, name), 0o755);
}
const baseEnv = { HOME: home, PATH: bin, XDG_CONFIG_HOME: join(home, "config") };
const calls = async () => (await readFile(callLog, "utf8").catch(() => "")).split("\n").filter(Boolean);

after(async () => rm(home, { recursive: true, force: true }));
beforeEach(async () => {
  await rm(callLog, { force: true });
  await rm(join(home, "Library"), { recursive: true, force: true });
  await rm(join(home, "config"), { recursive: true, force: true });
});

describe("installing the sync service", () => {
  it("on macOS, loads it the first time", async () => {
    const env = { ...baseEnv, STUB_PRINT: "" };
    const result = await SYNC_SERVICE.install({ env, platform: "darwin", logDir: home });
    assert.equal(result.installed, true);
    assert.ok((await calls()).some((call) => call.startsWith("launchctl bootstrap")));
  });

  it("on macOS, leaves a loaded and running service alone: no reload, no start", async () => {
    await SYNC_SERVICE.install({ env: { ...baseEnv, STUB_PRINT: "" }, platform: "darwin", logDir: home });
    await rm(callLog, { force: true });
    const env = { ...baseEnv, STUB_PRINT: "state = running" };
    const result = await SYNC_SERVICE.install({ env, platform: "darwin", logDir: home });
    assert.equal(result.unchanged, true);
    const made = await calls();
    assert.ok(!made.some((call) => /bootstrap|bootout|kickstart/u.test(call)), made.join("; "));
  });

  it("on macOS, starts an unchanged service that is loaded but down: it exited 0 after `sync off`, and nothing else would", async () => {
    await SYNC_SERVICE.install({ env: { ...baseEnv, STUB_PRINT: "" }, platform: "darwin", logDir: home });
    await rm(callLog, { force: true });
    const env = { ...baseEnv, STUB_PRINT: "state = not running" };
    const result = await SYNC_SERVICE.install({ env, platform: "darwin", logDir: home });
    assert.equal(result.unchanged, true);
    const made = await calls();
    assert.ok(
      made.some((call) => call.startsWith("launchctl kickstart")),
      made.join("; "),
    );
    assert.ok(!made.some((call) => /bootstrap|bootout/u.test(call)), "started, not reloaded");
  });

  it("on Linux, starts an unchanged unit that is not active, and leaves an active one", async () => {
    await SYNC_SERVICE.install({ env: { ...baseEnv, STUB_ACTIVE: "no" }, platform: "linux", logDir: home });
    await rm(callLog, { force: true });
    await SYNC_SERVICE.install({ env: { ...baseEnv, STUB_ACTIVE: "yes" }, platform: "linux", logDir: home });
    assert.ok(!(await calls()).some((call) => /\bstart\b|restart|enable/u.test(call)), "active: left alone");
    await rm(callLog, { force: true });
    // Same file on disk, not active: started.
    const result = await SYNC_SERVICE.install({
      env: { ...baseEnv, STUB_ACTIVE: "no" },
      platform: "linux",
      logDir: home,
    });
    assert.equal(result.installed, true);
    assert.ok((await calls()).some((call) => /systemctl --user (re)?start|enable --now/u.test(call)));
  });
});

describe("refreshing the sync service after an install or update", () => {
  it("adds nothing where it is not installed", async () => {
    const result = await SYNC_SERVICE.refresh({
      env: { ...baseEnv, STUB_PRINT: "" },
      platform: "darwin",
      logDir: home,
    });
    assert.equal(result.state, "absent");
    assert.deepEqual(await calls(), []);
  });

  it("restarts a current one that is running, onto the new code, and never starts one that was stopped", async () => {
    await SYNC_SERVICE.install({ env: { ...baseEnv, STUB_PRINT: "" }, platform: "darwin", logDir: home });
    await rm(callLog, { force: true });
    const down = { ...baseEnv, STUB_PRINT: "state = not running" };
    assert.equal((await SYNC_SERVICE.refresh({ env: down, platform: "darwin", logDir: home })).state, "restarted");
    assert.ok(!(await calls()).some((call) => call.startsWith("launchctl kickstart")), "stopped stays stopped");
    await rm(callLog, { force: true });
    const up = { ...baseEnv, STUB_PRINT: "state = running" };
    await SYNC_SERVICE.refresh({ env: up, platform: "darwin", logDir: home });
    assert.ok(
      (await calls()).some((call) => /launchctl kickstart -k /u.test(call)),
      "running: restarted",
    );
  });

  it("rewrites and reloads a file an older zclaude wrote", async () => {
    const env = { ...baseEnv, STUB_PRINT: "state = running" };
    await mkdir(join(home, "Library", "LaunchAgents"), { recursive: true });
    await writeFile(SYNC_SERVICE.agentPath(env), "<plist>/opt/homebrew/Cellar/node/26.9.0/bin/node</plist>\n");
    const result = await SYNC_SERVICE.refresh({ env, platform: "darwin", logDir: home });
    assert.equal(result.state, "rewritten");
    const text = await readFile(SYNC_SERVICE.agentPath(env), "utf8");
    assert.ok(text.includes(SYNC_SERVICE.command({ env }).at(-1)), "the current command is written");
    assert.ok((await calls()).some((call) => call.startsWith("launchctl bootstrap")));
  });

  it("on Linux, rewrites a stale unit the same way", async () => {
    const env = { ...baseEnv, STUB_ACTIVE: "yes" };
    await mkdir(join(home, "config", "systemd", "user"), { recursive: true });
    await writeFile(SYNC_SERVICE.unitPath(env), "[Service]\nExecStart=/old/node /old/zclaude.js sync watch\n");
    assert.equal((await SYNC_SERVICE.refresh({ env, platform: "linux", logDir: home })).state, "rewritten");
    assert.match(await readFile(SYNC_SERVICE.unitPath(env), "utf8"), /ExecStart=.*bin\/zclaude\.js sync watch/u);
  });
});
