import assert from "node:assert/strict";
import { mkdir, rm, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { bumpPatch } from "../scripts/bump-version.js";
import { readState } from "../src/store.js";
import {
  checkForUpdate,
  compareVersions,
  detectInstallKind,
  fetchLatestVersion,
  programOutput,
} from "../src/update.js";
import { isolatedEnv, jsonResponse, mockFetch, tempHome } from "./helpers.js";

describe("versions", () => {
  it("compares semver numerically", () => {
    assert.ok(compareVersions("0.1.10", "0.1.9") > 0);
    assert.ok(compareVersions("1.0.0", "0.99.99") > 0);
    assert.equal(compareVersions("0.1.0", "0.1.0"), 0);
    assert.ok(compareVersions("0.1", "0.1.1") < 0);
    assert.ok(compareVersions(undefined, "0.0.1") < 0);
  });
  it("bumps the patch component only", () => {
    assert.equal(bumpPatch("0.1.9"), "0.1.10");
    assert.equal(bumpPatch("2.0.0"), "2.0.1");
    assert.throws(() => bumpPatch("1.2"), /non-semver/u);
  });
  it("reads the latest version from GitHub and tolerates failures", async () => {
    assert.equal(await fetchLatestVersion({ fetchImpl: mockFetch(() => jsonResponse({ version: "0.2.5" })) }), "0.2.5");
    assert.equal(await fetchLatestVersion({ fetchImpl: mockFetch(() => jsonResponse({ nope: 1 })) }), null);
    assert.equal(
      await fetchLatestVersion({
        fetchImpl: () => {
          throw new Error("offline");
        },
      }),
      null,
    );
  });
});

describe("install kind", () => {
  const home = "/Users/someone";
  const env = { HOME: home };
  it("knows the installer's copy under a HOME reached through a symlink", async () => {
    const real = await tempHome();
    const link = join(real.dir, "..", `link-${process.pid}`);
    await mkdir(join(real.dir, ".zclaude", "app", "bin"), { recursive: true });
    await writeFile(join(real.dir, ".zclaude", "app", "bin", "zclaude.js"), "");
    await symlink(real.dir, link);
    try {
      // The script resolves to the real path; the home it is compared with is the link.
      const scriptPath = join(link, ".zclaude", "app", "bin", "zclaude.js");
      assert.equal(detectInstallKind({ scriptPath, env: { HOME: link }, home: link }), "installer");
    } finally {
      await rm(link, { force: true });
      await real.cleanup();
    }
  });

  it("recognises the curl installer, npm and a checkout", () => {
    assert.equal(detectInstallKind({ scriptPath: `${home}/.zclaude/app/bin/zclaude.js`, env, home }), "installer");
    assert.equal(
      detectInstallKind({ scriptPath: `${home}/.npm/_npx/abc123/node_modules/zclaude/bin/zclaude.js`, env, home }),
      "npm",
    );
    assert.equal(
      detectInstallKind({ scriptPath: "/opt/homebrew/lib/node_modules/zclaude/bin/zclaude.js", env, home }),
      "npm",
    );
    assert.equal(
      detectInstallKind({ scriptPath: `${home}/.npm-global/lib/node_modules/zclaude/bin/zclaude.js`, env, home }),
      "npm",
    );
    assert.equal(detectInstallKind({ scriptPath: `${home}/work/zclaude/bin/zclaude.js`, env, home }), "checkout");
    assert.equal(
      detectInstallKind({
        scriptPath: `${home}/work/zclaude/bin/zclaude.js`,
        env: { ...env, ZCLAUDE_INSTALL_KIND: "npm" },
        home,
      }),
      "npm",
      "the kind can be forced",
    );
    assert.equal(
      detectInstallKind({
        scriptPath: "/custom/app/bin/zclaude.js",
        env: { ...env, ZCLAUDE_INSTALL_DIR: "/custom/app" },
        home,
      }),
      "installer",
    );
  });
});

describe("update check", () => {
  let home;
  let env;
  before(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
  });
  after(() => home.cleanup());

  it("fetches at most once a day and reports only newer versions", async () => {
    const fetchImpl = mockFetch(() => jsonResponse({ version: "9.9.9" }));
    const day = 24 * 60 * 60 * 1000;
    const start = 10 * day;
    assert.equal(await checkForUpdate({ env, now: start, fetchImpl, current: "0.1.0" }), "9.9.9");
    assert.equal(fetchImpl.calls.length, 1);
    assert.equal(await checkForUpdate({ env, now: start + day / 2, fetchImpl, current: "0.1.0" }), "9.9.9", "cached");
    assert.equal(fetchImpl.calls.length, 1);
    assert.equal(await checkForUpdate({ env, now: start + day / 2, fetchImpl, current: "9.9.9" }), null, "not newer");
    assert.equal(await checkForUpdate({ env, now: start + day + 1, fetchImpl, current: "0.1.0" }), "9.9.9");
    assert.equal(fetchImpl.calls.length, 2);
    const state = await readState(env);
    assert.equal(state.latestVersion, "9.9.9");
  });
  it("is silent when disabled, in CI, or offline", async () => {
    const boom = () => {
      throw new Error("offline");
    };
    assert.equal(await checkForUpdate({ env: { ...env, ZCLAUDE_NO_UPDATE_CHECK: "1" }, fetchImpl: boom }), null);
    assert.equal(await checkForUpdate({ env: { ...env, CI: "1" }, fetchImpl: boom }), null);
    const fresh = isolatedEnv(join(home.dir, "fresh"));
    assert.equal(await checkForUpdate({ env: fresh, now: Date.now(), fetchImpl: boom, current: "0.1.0" }), null);
  });
});

describe("looking up the newest version", () => {
  // raw.githubusercontent serves a cached copy for several minutes, so a
  // version pushed moments ago reads as the previous one. The contents API
  // answers with the file as it is now, and is the one source.
  it("asks the contents API, once, and nothing else", async () => {
    const seen = [];
    const fetchImpl = async (url) => {
      seen.push(String(url));
      return Response.json({ version: "9.9.9" });
    };
    assert.equal(await fetchLatestVersion({ fetchImpl }), "9.9.9");
    assert.deepEqual(seen, ["https://api.github.com/repos/gramini-tech/zclaude/contents/package.json?ref=main"]);
  });

  it("answers null when the API is rate limited, and asks nowhere else", async () => {
    const seen = [];
    const fetchImpl = async (url) => {
      seen.push(String(url));
      return Response.json({ message: "API rate limit exceeded" }, { status: 403 });
    };
    assert.equal(await fetchLatestVersion({ fetchImpl }), null);
    assert.equal(seen.length, 1);
  });

  it("returns null for anything that is not a version, and for a failure", async () => {
    const reply = (body) => async () => Response.json(body);
    assert.equal(await fetchLatestVersion({ fetchImpl: reply({}) }), null);
    assert.equal(await fetchLatestVersion({ fetchImpl: reply({ version: "main" }) }), null);
    assert.equal(await fetchLatestVersion({ fetchImpl: async () => Response.json({}, { status: 404 }) }), null);
    assert.equal(
      await fetchLatestVersion({
        fetchImpl: async () => {
          throw new Error("offline");
        },
      }),
      null,
    );
  });
});

describe("starting npm and an installed zclaude", () => {
  /** An execFile that records what it was asked to start and answers with `out`. */
  const recorder = (out) => {
    const seen = [];
    const impl = (command, args, options, done) => {
      seen.push({ command, args, options });
      done(null, out);
    };
    return { seen, impl };
  };

  it("goes through cmd.exe for a Windows batch file, which Node refuses to spawn bare (spawn EINVAL)", async () => {
    const { seen, impl } = recorder("C:\\Users\\v\\AppData\\Roaming\\npm\n");
    const out = await programOutput("npm.cmd", ["prefix", "-g"], {}, { execFileImpl: impl, platform: "win32" });
    assert.equal(out, "C:\\Users\\v\\AppData\\Roaming\\npm");
    const [{ command, args, options }] = seen;
    assert.match(command, /cmd(\.exe)?$/iu);
    assert.deepEqual(args.slice(0, 3), ["/d", "/s", "/c"]);
    assert.equal(args[3], '"npm.cmd ^"prefix^" ^"-g^""', "each argument quoted, then caret-escaped for cmd.exe");
    assert.equal(options.windowsVerbatimArguments, true);
    assert.equal(options.shell, undefined, "never a bare shell, which joins arguments unquoted");
  });

  it("starts anything else directly, and answers null when it fails", async () => {
    const { seen, impl } = recorder("/usr/local\n");
    assert.equal(
      await programOutput("npm", ["prefix", "-g"], {}, { execFileImpl: impl, platform: "darwin" }),
      "/usr/local",
    );
    assert.equal(seen[0].command, "npm");
    const failing = (command, args, options, done) => done(new Error("ENOENT"), "");
    assert.equal(await programOutput("npm", ["-v"], {}, { execFileImpl: failing, platform: "linux" }), null);
  });
});
