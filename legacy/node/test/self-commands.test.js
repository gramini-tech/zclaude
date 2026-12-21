// `zclaude self-uninstall` takes out what zclaude put outside its own home:
// the router's service, the claude shims, the renewal schedule. Everything
// runs against a temporary HOME with stub service managers on PATH, as a
// checkout install so that no package manager is called.

import assert from "node:assert/strict";
import { chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, beforeEach, describe, it } from "node:test";

import { agentPath, installDaemon, unitPath } from "../src/router/daemon.js";
import { putRegistered } from "../src/profiles/registry.js";
import { cmdSelfServices, cmdSelfUninstall, globalPackageDir } from "../src/self-commands.js";
import { shimStatus } from "../src/global.js";
import { offMarkerPath } from "../src/config.js";
import { loadCredential, readState, saveCredential, writeState } from "../src/store.js";

const home = await mkdtemp(join(tmpdir(), "zclaude-self-uninstall-"));
const bin = join(home, "stubs");
const log = join(home, "calls.log");
await mkdir(bin, { recursive: true });
for (const name of ["launchctl", "systemctl"]) {
  await writeFile(join(bin, name), `#!/bin/sh\necho "${name} $@" >> "${log}"\nexit 0\n`);
  await chmod(join(bin, name), 0o755);
}
const env = {
  HOME: home,
  ZCLAUDE_HOME: join(home, ".zclaude"),
  XDG_CONFIG_HOME: join(home, ".config"),
  PATH: bin,
  ZCLAUDE_NO_KEYCHAIN: "1",
  ZCLAUDE_INSTALL_KIND: "checkout",
  NO_COLOR: "1",
};
const service = () => (process.platform === "darwin" ? agentPath(env) : unitPath(env));

after(async () => {
  await rm(home, { recursive: true, force: true });
});
beforeEach(async () => {
  await rm(log, { force: true });
  await mkdir(env.ZCLAUDE_HOME, { recursive: true });
  await writeFile(join(env.ZCLAUDE_HOME, "router.json"), "{}");
  await installDaemon({ env, logDir: join(env.ZCLAUDE_HOME, "logs") });
});

async function quietly(work) {
  const original = process.stderr.write.bind(process.stderr);
  process.stderr.write = () => true;
  try {
    return await work();
  } finally {
    process.stderr.write = original;
  }
}

describe("self-uninstall and the router service", () => {
  it("unloads and removes the router's service, then removes the home", async (t) => {
    if (!["darwin", "linux"].includes(process.platform)) {
      t.skip("service managers are launchd and systemd");
      return;
    }
    await stat(service());
    await rm(log, { force: true });
    await quietly(() => cmdSelfUninstall({ options: {}, env }));
    await assert.rejects(stat(service()), "the service definition is gone");
    const calls = await readFile(log, "utf8");
    assert.match(
      calls,
      process.platform === "darwin"
        ? /launchctl bootout .*com\.zclaude\.router/u
        : /systemctl --user disable --now zclaude-router/u,
    );
    await assert.rejects(stat(env.ZCLAUDE_HOME), "the home directory is gone");
  });

  it("with --keep-config leaves the home and does not touch what lives outside it", async (t) => {
    if (!["darwin", "linux"].includes(process.platform)) {
      t.skip("service managers are launchd and systemd");
      return;
    }
    await rm(log, { force: true });
    await putRegistered({ name: "glm", provider: "zai", dir: join(home, "glm") }, env);
    await saveCredential(
      { apiKey: "0123456789abcdef0123.ABCDEFGHIJKLMNOPQRSTUV", email: "z@x.y" },
      { env, profile: "glm" },
    );
    await quietly(() => cmdSelfUninstall({ options: { keepConfig: true }, env }));
    assert.ok(await stat(env.ZCLAUDE_HOME));
    assert.ok(await stat(service()), "kept settings keep the service too");
    assert.ok(await loadCredential({ env, profile: "glm" }), "a kept profile keeps its login");
  });
});

describe("where npm put the global package", () => {
  it("is <prefix>/lib/node_modules on POSIX and <prefix>\\node_modules on Windows, where bin is the prefix", () => {
    assert.equal(globalPackageDir("/usr/local/bin", "darwin"), join("/usr/local", "lib", "node_modules", "zclaude"));
    assert.equal(
      globalPackageDir("C:/Users/v/AppData/Roaming/npm", "win32"),
      join("C:/Users/v/AppData/Roaming/npm", "node_modules", "zclaude"),
    );
  });
});

describe("every install puts the claude shims in", () => {
  const services = async () => {
    const out = [];
    const original = process.stdout.write.bind(process.stdout);
    process.stdout.write = (chunk) => {
      out.push(String(chunk));
      return true;
    };
    try {
      await quietly(() => cmdSelfServices({ env, options: { json: true } }));
    } finally {
      process.stdout.write = original;
    }
    return JSON.parse(out.join(""));
  };

  it("installs them where there were none, rewrites them after, and puts the PATH line in the shell rc", async () => {
    await writeFile(join(home, ".zshrc"), "export EDITOR=vi\n");
    assert.equal((await services()).shims.state, "rewritten");
    assert.equal(shimStatus({ env }).installed, true);
    assert.match(await readFile(join(home, ".zshrc"), "utf8"), /export EDITOR=vi\n.*zclaude/su);
    assert.equal((await services()).shims.state, "current", "present: written again for this copy");
    assert.equal(
      (await readFile(join(home, ".zshrc"), "utf8")).split("\n").filter((line) => line.includes(".zclaude/bin")).length,
      1,
      "one PATH line, however often it runs",
    );
  });

  it("leaves them out while the kill switch is off, and where they were removed by hand", async () => {
    await writeFile(offMarkerPath(env), "{}");
    try {
      assert.equal((await services()).shims.state, "off");
    } finally {
      await rm(offMarkerPath(env), { force: true });
    }
    await writeState({ shimsDeclined: true }, env);
    try {
      assert.equal((await services()).shims.state, "declined");
    } finally {
      await writeState({ shimsDeclined: false }, env);
    }
    assert.equal((await readState(env)).shimsDeclined, false);
  });
});
