// The kill switch: `zclaude off` puts every claude back on the default login
// and `zclaude on` puts back what it took, and the marker alone is honoured by
// both shims without Node, so a broken zclaude can still be switched off.
// Everything runs against a temporary HOME with stub service managers on PATH.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { chmod, mkdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";

import { offMarkerPath } from "../src/config.js";
import { installShims, shimDir, shimScript, shimStatus } from "../src/global.js";
import { cmdOff, cmdOn, isOff, offRecord } from "../src/kill-switch.js";
import { loadRouterConfig, writeRouterConfig } from "../src/router/config.js";
import { captureOutput, isolatedEnv, tempHome } from "./helpers.js";

const MARKER = "# zclaude: claude follows `zclaude use`";

/** Run a script and collect its stdout. */
const runScript = (path, args, env) =>
  new Promise((resolve, reject) => {
    execFile(path, args, { env, encoding: "utf8" }, (error, stdout) => (error ? reject(error) : resolve(stdout)));
  });

describe("zclaude off and on", () => {
  let home;
  let env;
  beforeEach(async () => {
    home = await tempHome();
    const stubs = join(home.dir, "stubs");
    await mkdir(stubs, { recursive: true });
    for (const tool of ["launchctl", "systemctl"]) {
      await writeFile(join(stubs, tool), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    }
    env = isolatedEnv(home.dir, { PATH: stubs, NO_COLOR: "1" });
    await writeFile(join(home.dir, ".zshrc"), "export EDITOR=vi\n");
  });
  afterEach(() => home.cleanup());

  const quietly = (work) => captureOutput(work);

  it("records what was on, turns routing off and takes the shims, their PATH line and the editor setting out", async () => {
    await installShims({ env, platform: "linux", node: "/opt/node/bin/node" });
    const { config } = await loadRouterConfig({ env });
    await writeRouterConfig({ ...config, enabled: true, anthropic: "balanced" }, { env });

    await quietly(() => cmdOff({ env, options: {}, platform: "linux" }));

    assert.equal(isOff(env), true);
    const record = await offRecord(env);
    assert.deepEqual([record.routing, record.anthropic, record.shims], [true, "balanced", true]);
    assert.equal((await loadRouterConfig({ env })).config.enabled, false);
    assert.equal(shimStatus({ env }).installed, false, "the shims are gone");
    assert.doesNotMatch(await readFile(join(home.dir, ".zshrc"), "utf8"), new RegExp(MARKER.replaceAll("`", "."), "u"));
  });

  it("keeps the first record when run twice, so `on` puts back what was there before the first", async () => {
    await installShims({ env, platform: "linux", node: "/opt/node/bin/node" });
    await quietly(() => cmdOff({ env, options: {}, platform: "linux" }));
    await quietly(() => cmdOff({ env, options: {}, platform: "linux" }));
    assert.equal((await offRecord(env)).shims, true);
  });

  it("`on` writes the shims back and turns routing on again in its mode, then removes the marker", async () => {
    await installShims({ env, platform: "linux", node: "/opt/node/bin/node" });
    const { config } = await loadRouterConfig({ env });
    await writeRouterConfig({ ...config, enabled: true, anthropic: "balanced" }, { env });
    await quietly(() => cmdOff({ env, options: {}, platform: "linux" }));

    const asked = [];
    const routerOn = async (context) => {
      asked.push(context.options);
      return 0;
    };
    await quietly(() => cmdOn({ env, options: {}, platform: "linux" }, { routerOn }));

    assert.equal(isOff(env), false);
    assert.equal(shimStatus({ env }).installed, true);
    assert.match(await readFile(join(home.dir, ".zshrc"), "utf8"), /zclaude/u);
    assert.equal(asked.length, 1);
    assert.deepEqual([asked[0].yes, asked[0].balanced, asked[0].args], [true, true, ["on"]]);
  });

  it("a marker made by hand is undone by `on` without turning on anything it did not record", async () => {
    await mkdir(join(home.dir, ".zclaude"), { recursive: true });
    await writeFile(offMarkerPath(env), "");
    assert.deepEqual(await offRecord(env), {});
    let routed = false;
    const routerOn = async () => {
      routed = true;
      return 0;
    };
    await quietly(() => cmdOn({ env, options: {}, platform: "linux" }, { routerOn }));
    assert.equal(isOff(env), false);
    assert.equal(routed, false);
    assert.equal(shimStatus({ env }).installed, false);
  });

  it("on Windows records the batch shims it removes, and `on` writes them back", async () => {
    const run = async () => ({ ok: true });
    await installShims({ env, platform: "win32", node: "C:/node/node.exe", run });
    await quietly(() => cmdOff({ env, options: {}, platform: "win32" }));
    assert.equal((await offRecord(env)).shims, true);
    assert.equal(shimStatus({ env, platform: "win32" }).installed, false);
    await quietly(() => cmdOn({ env, options: {}, platform: "win32" }, { routerOn: async () => 0 }));
    assert.equal(shimStatus({ env, platform: "win32" }).installed, true);
  });

  it("`on` when zclaude is not off changes nothing", async () => {
    const { err } = await quietly(() => cmdOn({ env, options: {} }, { routerOn: async () => assert.fail("no") }));
    assert.match(err, /not off/u);
  });
});

describe("the shims with the marker present", () => {
  let home;
  beforeEach(async () => {
    home = await tempHome();
  });
  afterEach(() => home.cleanup());

  /** A directory holding a `claude` that prints what it was given, standing in for the real one. */
  async function realClaude() {
    const dir = join(home.dir, "real");
    await mkdir(dir, { recursive: true });
    await writeFile(join(dir, "claude"), '#!/bin/sh\necho "real $*"\n', { mode: 0o755 });
    return dir;
  }

  it("the terminal shim starts the next claude on PATH, never itself and never Node", async () => {
    const env = isolatedEnv(home.dir);
    const off = offMarkerPath(env);
    await mkdir(join(home.dir, ".zclaude"), { recursive: true });
    await writeFile(off, "");
    const dir = shimDir(env);
    await mkdir(dir, { recursive: true });
    const shim = join(dir, "claude");
    // Node and the runner do not exist: reaching either would fail the run.
    const text = shimScript({
      wrapper: false,
      node: "/nonexistent/node",
      entry: "/nonexistent/zclaude.js",
      runner: "/nonexistent/zclaude",
      table: join(home.dir, ".zclaude", "launch.env"),
      off,
    });
    await writeFile(shim, text, { mode: 0o755 });
    await chmod(shim, 0o755);
    const real = await realClaude();
    const out = await runScript(shim, ["-p", "a b"], { PATH: `${dir}:${real}:/usr/bin:/bin` });
    assert.equal(out, "real -p a b\n");
  });

  it("the editor wrapper starts the claude the editor named, as the editor asked", async () => {
    const env = isolatedEnv(home.dir);
    const off = offMarkerPath(env);
    await mkdir(join(home.dir, ".zclaude"), { recursive: true });
    await writeFile(off, "");
    const wrapper = join(home.dir, "wrapper");
    const text = shimScript({
      wrapper: true,
      node: "/nonexistent/node",
      entry: "/nonexistent/zclaude.js",
      runner: "/nonexistent/zclaude",
      off,
    });
    await writeFile(wrapper, text, { mode: 0o755 });
    const real = await realClaude();
    const out = await runScript(wrapper, [join(real, "claude"), "--output-format", "stream-json"], {
      PATH: "/usr/bin:/bin",
    });
    assert.equal(out, "real --output-format stream-json\n");
  });

  it("without the marker both shims take zclaude's path", async () => {
    const env = isolatedEnv(home.dir);
    const off = offMarkerPath(env);
    await rm(off, { force: true });
    const wrapper = join(home.dir, "wrapper");
    const fakeNode = join(home.dir, "node");
    await writeFile(fakeNode, '#!/bin/sh\necho "zclaude $*"\n', { mode: 0o755 });
    const entry = join(home.dir, "zclaude.js");
    await writeFile(entry, "");
    await writeFile(wrapper, shimScript({ wrapper: true, node: fakeNode, entry, runner: "/nonexistent", off }), {
      mode: 0o755,
    });
    const real = await realClaude();
    const out = await runScript(wrapper, [join(real, "claude")], { PATH: "/usr/bin:/bin" });
    assert.match(out, /^zclaude .*zclaude\.js exec --wrapper -- /u);
    await assert.rejects(stat(off));
  });
});
