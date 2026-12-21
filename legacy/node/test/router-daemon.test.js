// The router's service definition and its lifecycle: what the plist and the
// unit say, where they are written, and that install, start and uninstall ask
// the service manager the right things. The managers are stub scripts on PATH,
// and HOME is a temporary directory, so nothing real is touched.
//
// A reload restarts the router and cuts every reply it is streaming, so an
// install that would change nothing (zclaude asking at every launch) asks the
// manager only whether the service is up, and leaves it there.

import assert from "node:assert/strict";
import { chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { homedir, tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { after, beforeEach, describe, it } from "node:test";

import {
  LABEL,
  agentPath,
  installDaemon,
  plistFor,
  serveCommand,
  startDaemon,
  uninstallDaemon,
  unitFor,
  unitPath,
} from "../src/router/daemon.js";
import { launchdDomain } from "../src/os-service.js";

const home = await mkdtemp(join(tmpdir(), "zclaude-router-daemon-"));
const bin = join(home, "stubs");
const log = join(home, "calls.log");
await mkdir(bin, { recursive: true });
for (const name of ["launchctl", "systemctl"]) {
  const body = `echo "${name} $@" >> "${log}"\n[ -n "$STUB_FAIL" ] && case "$*" in *"$STUB_FAIL"*) echo "refused" >&2; exit 1;; esac\nexit 0`;
  await writeFile(join(bin, name), `#!/bin/sh\n${body}\n`);
  await chmod(join(bin, name), 0o755);
}
const env = { HOME: home, PATH: bin };
// A scratch home's own label: never the live router's.
const NAME = LABEL(env);
const UNIT = unitPath(env).split("/").pop();
const logDir = join(home, "logs");

after(async () => {
  await rm(home, { recursive: true, force: true });
});
beforeEach(async () => {
  await rm(log, { force: true });
  await rm(join(home, "Library"), { recursive: true, force: true });
  await rm(join(home, ".config"), { recursive: true, force: true });
});
const calls = async () => (await readFile(log, "utf8").catch(() => "")).split("\n").filter(Boolean);

describe("where the definition lives", () => {
  it("is the bare label for the account's own ~/.zclaude, and a scoped one for any other home", () => {
    const own = { HOME: homedir(), ZCLAUDE_HOME: join(userInfo().homedir, ".zclaude") };
    assert.equal(LABEL(own), "com.zclaude.router");
    assert.match(NAME, /^com\.zclaude\.router\.[0-9a-f]{8}$/u);
    assert.notEqual(LABEL({ HOME: join(home, "other") }), NAME, "each home its own");
  });

  it("is a LaunchAgent under HOME on macOS", () => {
    assert.equal(agentPath(env), join(home, "Library", "LaunchAgents", `${NAME}.plist`));
  });

  it("is a systemd user unit under XDG_CONFIG_HOME, or HOME/.config", () => {
    assert.match(unitPath(env), /zclaude-router-[0-9a-f]{8}\.service$/u);
    assert.equal(unitPath(env), join(home, ".config", "systemd", "user", unitPath(env).split("/").pop()));
    assert.equal(
      unitPath({ ...env, XDG_CONFIG_HOME: "/x/cfg" }),
      join("/x/cfg", "systemd", "user", unitPath(env).split("/").pop()),
    );
  });
});

describe("serveCommand", () => {
  it("runs this installation's entry as `router serve`, with a small young generation and no old-space cap", () => {
    const [node, semi, entry, ...rest] = serveCommand({ env, node: process.execPath });
    assert.ok(node.endsWith("node") || node === process.execPath);
    assert.equal(semi, "--max-semi-space-size=2");
    // A cap under limits.bodyBytes (64 MB) would kill the router on one large request.
    assert.ok(serveCommand({ env }).every((part) => !part.startsWith("--max-old-space-size")));
    assert.match(entry, /bin[/\\]zclaude\.js$/u);
    assert.deepEqual(rest, ["router", "serve"]);
  });
});

describe("plistFor", () => {
  const plist = plistFor(["/usr/bin/node", "/opt/a&b/zclaude.js", "router", "serve"], { logFile: "/l/router.log" });

  it("restarts only after a crash: KeepAlive on an unsuccessful exit, so a clean idle exit stays down", () => {
    assert.match(plist, /<key>KeepAlive<\/key>\s*<dict><key>SuccessfulExit<\/key><false\/><\/dict>/u);
    assert.match(plist, /<key>RunAtLoad<\/key><true\/>/u);
    assert.match(plist, /<key>ThrottleInterval<\/key><integer>5<\/integer>/u);
  });

  it("carries the label, the program arguments in order and the log file for both streams", () => {
    assert.match(plist, /<key>Label<\/key><string>com\.zclaude\.router<\/string>/u);
    const args = [...plist.matchAll(/<string>([^<]*)<\/string>/gu)].map((match) => match[1]);
    assert.deepEqual(args.slice(1, 5), ["/usr/bin/node", "/opt/a&amp;b/zclaude.js", "router", "serve"]);
    assert.match(plist, /StandardOutPath<\/key><string>\/l\/router\.log/u);
    assert.match(plist, /StandardErrorPath<\/key><string>\/l\/router\.log/u);
  });

  it("starts with the XML and DOCTYPE lines launchd needs", () => {
    assert.ok(plist.startsWith('<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC'));
    assert.ok(plist.includes(["http:", "//www.apple.com/DTDs/PropertyList-1.0.dtd"].join("")));
  });
});

describe("unitFor", () => {
  it("restarts on failure only, is wanted by default.target, and quotes an argument with a space", () => {
    const unit = unitFor(["/usr/bin/node", "/opt/my dir/zclaude.js", "router", "serve"]);
    assert.match(unit, /^Restart=on-failure$/mu);
    assert.match(unit, /^WantedBy=default\.target$/mu);
    assert.match(unit, /^ExecStart=\/usr\/bin\/node "\/opt\/my dir\/zclaude\.js" router serve$/mu);
  });
});

describe("installDaemon", () => {
  it("on macOS writes the plist (log under logDir) and bootstraps it", async () => {
    const result = await installDaemon({ env, platform: "darwin", logDir });
    assert.equal(result.installed, true);
    assert.equal(result.mechanism, "launchd");
    assert.equal(result.path, agentPath(env));
    const plist = await readFile(agentPath(env), "utf8");
    assert.match(plist, new RegExp(join(logDir, "router.log").replaceAll("/", "\\/"), "u"));
    assert.deepEqual(await calls(), [
      `launchctl print ${launchdDomain()}/${NAME}`,
      `launchctl bootout ${launchdDomain()}/${NAME}`,
      `launchctl bootstrap ${launchdDomain()} ${agentPath(env)}`,
    ]);
  });

  it("on macOS leaves a loaded service whose plist is unchanged alone: asked, never reloaded", async () => {
    const first = await installDaemon({ env, platform: "darwin", logDir });
    assert.equal(first.unchanged, undefined, "a first install loads the service");
    const written = await readFile(agentPath(env), "utf8");
    await rm(log);

    const again = await installDaemon({ env, platform: "darwin", logDir });
    assert.deepEqual(again, {
      installed: true,
      mechanism: "launchd",
      path: agentPath(env),
      detail: null,
      unchanged: true,
    });
    assert.equal(await readFile(agentPath(env), "utf8"), written, "the file is not rewritten either");
    assert.deepEqual(
      await calls(),
      [`launchctl print ${launchdDomain()}/${NAME}`],
      "one question, no bootout or bootstrap",
    );
  });

  it("on macOS rewrites and reloads a service whose plist changed, and loads one that is not loaded", async () => {
    await installDaemon({ env, platform: "darwin", logDir });
    const before = await readFile(agentPath(env), "utf8");
    await rm(log);

    // zclaude was reinstalled or the log moved: the plist it would write differs.
    const elsewhere = join(home, "elsewhere");
    const moved = await installDaemon({ env, platform: "darwin", logDir: elsewhere });
    assert.equal(moved.unchanged, undefined);
    assert.equal(moved.installed, true);
    const after = await readFile(agentPath(env), "utf8");
    assert.notEqual(after, before);
    assert.match(after, new RegExp(join(elsewhere, "router.log").replaceAll("/", "\\/"), "u"));
    assert.deepEqual(await calls(), [
      `launchctl print ${launchdDomain()}/${NAME}`,
      `launchctl bootout ${launchdDomain()}/${NAME}`,
      `launchctl bootstrap ${launchdDomain()} ${agentPath(env)}`,
    ]);

    // The same plist, but launchd is not holding the job (it exited cleanly
    // and nothing kicked it): `router on` has to bring it back.
    await rm(log);
    const unloaded = await installDaemon({
      env: { ...env, STUB_FAIL: "print" },
      platform: "darwin",
      logDir: elsewhere,
    });
    assert.equal(unloaded.installed, true);
    assert.equal(unloaded.unchanged, undefined);
    assert.deepEqual(await calls(), [
      `launchctl print ${launchdDomain()}/${NAME}`,
      `launchctl bootout ${launchdDomain()}/${NAME}`,
      `launchctl bootstrap ${launchdDomain()} ${agentPath(env)}`,
    ]);
  });

  it("on macOS reports a service that would not load, with what launchctl said", async () => {
    const result = await installDaemon({
      env: { ...env, STUB_FAIL: `${NAME}.plist` },
      platform: "darwin",
      logDir,
    });
    assert.equal(result.installed, false);
    assert.match(result.detail, /refused/u);
  });

  it("on Linux with systemd writes the unit, reloads, enables it now and restarts it", async () => {
    const result = await installDaemon({ env, platform: "linux", logDir });
    assert.deepEqual([result.installed, result.mechanism, result.path], [true, "systemd", unitPath(env)]);
    assert.match(await readFile(unitPath(env), "utf8"), /router serve/u);
    assert.deepEqual(await calls(), [
      "systemctl --user --version",
      `systemctl --user is-active ${UNIT}`,
      "systemctl --user daemon-reload",
      `systemctl --user enable --now ${UNIT}`,
      `systemctl --user restart ${UNIT}`,
    ]);
  });

  it("on Linux leaves an active service whose unit is unchanged alone: asked, never restarted", async () => {
    const first = await installDaemon({ env, platform: "linux", logDir });
    assert.equal(first.unchanged, undefined);
    const written = await readFile(unitPath(env), "utf8");
    await rm(log);

    const again = await installDaemon({ env, platform: "linux", logDir });
    assert.deepEqual(again, {
      installed: true,
      mechanism: "systemd",
      path: unitPath(env),
      detail: null,
      unchanged: true,
    });
    assert.equal(await readFile(unitPath(env), "utf8"), written);
    assert.deepEqual(
      await calls(),
      ["systemctl --user --version", `systemctl --user is-active ${UNIT}`],
      "is systemd here, is it active: no reload, enable or restart",
    );
  });

  it("on Linux reloads a service whose unit changed, and starts one that is inactive", async () => {
    await installDaemon({ env, platform: "linux", logDir });
    // Hand-edited, or written by another zclaude: not the unit it would write now.
    await writeFile(unitPath(env), "[Service]\nExecStart=/elsewhere/zclaude router serve\n");
    await rm(log);
    const changed = await installDaemon({ env, platform: "linux", logDir });
    assert.equal(changed.unchanged, undefined);
    assert.equal(changed.installed, true);
    assert.match(await readFile(unitPath(env), "utf8"), /^Restart=on-failure$/mu);
    assert.doesNotMatch(await readFile(unitPath(env), "utf8"), /elsewhere/u, "the hand-written one is gone");
    assert.deepEqual(await calls(), [
      "systemctl --user --version",
      `systemctl --user is-active ${UNIT}`,
      "systemctl --user daemon-reload",
      `systemctl --user enable --now ${UNIT}`,
      `systemctl --user restart ${UNIT}`,
    ]);

    // Unchanged unit, but the service is not running.
    await rm(log);
    const inactive = await installDaemon({ env: { ...env, STUB_FAIL: "is-active" }, platform: "linux", logDir });
    assert.equal(inactive.installed, true);
    assert.equal(inactive.unchanged, undefined);
    assert.deepEqual(await calls(), [
      "systemctl --user --version",
      `systemctl --user is-active ${UNIT}`,
      "systemctl --user daemon-reload",
      `systemctl --user enable --now ${UNIT}`,
      `systemctl --user restart ${UNIT}`,
    ]);
  });

  it("on Linux without a systemd user instance, and on Windows, installs nothing and says what to run", async () => {
    const linux = await installDaemon({ env: { ...env, STUB_FAIL: "--version" }, platform: "linux", logDir });
    const windows = await installDaemon({ env, platform: "win32", logDir });
    for (const result of [linux, windows]) {
      assert.equal(result.installed, false);
      assert.equal(result.mechanism, "none");
      assert.match(result.detail, /zclaude router serve/u);
    }
    await assert.rejects(stat(unitPath(env)));
  });
});

describe("startDaemon", () => {
  it("kickstarts the launchd job on macOS and starts the unit on Linux", async () => {
    assert.equal(await startDaemon({ env, platform: "darwin" }), true);
    assert.equal(await startDaemon({ env, platform: "linux" }), true);
    assert.deepEqual(await calls(), [
      `launchctl kickstart ${launchdDomain()}/${NAME}`,
      `systemctl --user start ${UNIT}`,
    ]);
  });

  it("is false when the manager refuses, and always false on Windows", async () => {
    assert.equal(await startDaemon({ env: { ...env, STUB_FAIL: "kickstart" }, platform: "darwin" }), false);
    assert.equal(await startDaemon({ env, platform: "win32" }), false);
  });
});

describe("uninstallDaemon", () => {
  it("on macOS unloads the agent and deletes its plist", async () => {
    await installDaemon({ env, platform: "darwin", logDir });
    await rm(log);
    const result = await uninstallDaemon({ env, platform: "darwin" });
    assert.deepEqual(result, { removed: true, path: agentPath(env) });
    await assert.rejects(stat(agentPath(env)));
    assert.deepEqual(await calls(), [`launchctl bootout ${launchdDomain()}/${NAME}`]);
  });

  it("on Linux disables and removes an installed unit, and does nothing when there is none", async () => {
    const none = await uninstallDaemon({ env, platform: "linux" });
    assert.equal(none.removed, false);
    assert.deepEqual(await calls(), [], "no unit, so the manager is not asked");
    await installDaemon({ env, platform: "linux", logDir });
    await rm(log);
    const done = await uninstallDaemon({ env, platform: "linux" });
    assert.equal(done.removed, true);
    await assert.rejects(stat(unitPath(env)));
    assert.deepEqual(await calls(), [`systemctl --user disable --now ${UNIT}`, "systemctl --user daemon-reload"]);
  });
});
