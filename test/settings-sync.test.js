// A profile's settings.json as a managed copy of the default one, with what was
// changed inside the profile folded back. These tests pin the two promises:
// shared settings arrive in every profile, and a private key never travels in
// either direction.

import assert from "node:assert/strict";
import { lstat, mkdir, readdir, readFile, stat, symlink, utimes, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";

import {
  applySettingsChanges,
  diffSettings,
  filterSettings,
  privatePaths,
  syncSettings,
  writeInjectSettings,
} from "../src/profiles/settings-sync.js";
import { tempHome } from "./helpers.js";

const byName = (a, b) => a.localeCompare(b);

const rich = {
  model: "opus",
  enabledPlugins: { "acme@1": true },
  permissions: { allow: ["Bash"] },
  env: {
    BASH_DEFAULT_TIMEOUT_MS: "600000",
    CLAUDE_CODE_SUBAGENT_MODEL: "sonnet",
    ANTHROPIC_MODEL: "opus",
    ANTHROPIC_API_KEY: "sk-ant",
    ANTHROPIC_AUTH_TOKEN: "tok",
    ANTHROPIC_BASE_URL: "https://proxy.internal",
    CLAUDE_CODE_OAUTH_TOKEN: "oauth",
    CLAUDE_CONFIG_DIR: "/somewhere",
    CLAUDE_SECURESTORAGE_CONFIG_DIR: "/secure",
  },
};

describe("filterSettings", () => {
  it("strips credentials, endpoints and config-dir overrides for every provider", () => {
    const { settings, removed } = filterSettings(rich, { provider: "anthropic" });
    for (const key of [
      "ANTHROPIC_API_KEY",
      "ANTHROPIC_AUTH_TOKEN",
      "ANTHROPIC_BASE_URL",
      "CLAUDE_CODE_OAUTH_TOKEN",
      "CLAUDE_CONFIG_DIR",
      "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    ]) {
      assert.equal(settings.env[key], undefined, `${key} stripped`);
      assert.ok(removed.includes(`env.${key}`));
    }
    assert.equal(settings.env.BASH_DEFAULT_TIMEOUT_MS, "600000", "unrelated settings survive");
    assert.deepEqual(settings.permissions, rich.permissions);
  });

  it("keeps model preferences and plugin enablement for an Anthropic profile", () => {
    const { settings } = filterSettings(rich, { provider: "anthropic" });
    assert.equal(settings.env.CLAUDE_CODE_SUBAGENT_MODEL, "sonnet");
    assert.equal(settings.env.ANTHROPIC_MODEL, "opus");
    assert.equal(settings.model, "opus");
    assert.deepEqual(settings.enabledPlugins, { "acme@1": true }, "plugins are shared now, so enablement travels");
  });

  it("strips every model key and `model` for a Z.ai profile, which would otherwise beat the GLM models", () => {
    const { settings, removed } = filterSettings(rich, { provider: "zai" });
    assert.equal(settings.env.CLAUDE_CODE_SUBAGENT_MODEL, undefined);
    assert.equal(settings.env.ANTHROPIC_MODEL, undefined);
    assert.equal(settings.model, undefined);
    assert.ok(removed.includes("env.ANTHROPIC_MODEL"));
    assert.ok(removed.includes("model"));
    assert.equal(settings.env.BASH_DEFAULT_TIMEOUT_MS, "600000");
  });

  it("never mutates its input, injects nothing, and drops an env block that becomes empty", () => {
    const input = structuredClone(rich);
    filterSettings(input, { provider: "zai" });
    assert.deepEqual(input, rich);
    const only = filterSettings({ env: { ANTHROPIC_API_KEY: "x" } }, { provider: "anthropic" });
    assert.equal(Object.hasOwn(only.settings, "env"), false);
    const withInject = filterSettings({ a: 1 }, { provider: "anthropic", inject: { ANTHROPIC_BASE_URL: "u" } });
    assert.deepEqual(withInject.settings, { a: 1 }, "injection is the --settings file's job, not the filter's");
  });

  it("copes with odd input", () => {
    assert.deepEqual(filterSettings(null, { provider: "zai" }).settings, {});
    assert.deepEqual(filterSettings([1, 2], { provider: "anthropic" }).settings, {});
    assert.deepEqual(filterSettings({ env: "not an object", model: "x" }, { provider: "zai" }).settings, {
      env: "not an object",
    });
  });

  it("privatePaths names the model paths for zai only", () => {
    assert.ok(privatePaths("anthropic").every((path) => path[0] !== "model"));
    assert.ok(privatePaths("zai").some((path) => path.length === 1 && path[0] === "model"));
    assert.ok(privatePaths("anthropic").some((path) => path.join(".") === "env.ANTHROPIC_API_KEY"));
  });
});

describe("diffSettings and applySettingsChanges", () => {
  it("lists changed, added and deleted leaves, walking objects and comparing arrays whole", () => {
    const base = { a: 1, env: { X: "1", Y: "2" }, list: [1, 2], gone: true, same: { deep: 1 } };
    const next = { a: 2, env: { X: "1", Z: "3" }, list: [1, 2, 3], same: { deep: 1 }, fresh: { n: 1 } };
    const changes = diffSettings(base, next);
    const by = Object.fromEntries(changes.map((change) => [change.path.join("."), change]));
    assert.deepEqual(Object.keys(by).toSorted(byName), ["a", "env.Y", "env.Z", "fresh", "gone", "list"]);
    assert.equal(by.a.value, 2);
    assert.equal(by["env.Y"].deleted, true);
    assert.equal(by["env.Z"].value, "3");
    assert.deepEqual(by.list.value, [1, 2, 3]);
    assert.deepEqual(by.fresh.value, { n: 1 });
    assert.equal(by.gone.deleted, true);
  });

  it("finds nothing between equal documents", () => {
    assert.deepEqual(diffSettings(rich, structuredClone(rich)), []);
  });

  it("applies changes to a copy, creating objects on the way down", () => {
    const target = { env: { KEEP: "1", DROP: "2" }, other: 1 };
    const out = applySettingsChanges(target, [
      { path: ["env", "NEW"], value: "n" },
      { path: ["env", "DROP"], deleted: true },
      { path: ["deep", "er", "x"], value: 1 },
      { path: [], value: "ignored" },
    ]);
    assert.deepEqual(out, { env: { KEEP: "1", NEW: "n" }, other: 1, deep: { er: { x: 1 } } });
    assert.equal(target.env.DROP, "2", "the target is not mutated");
  });

  it("round-trips: applying diff(base, next) to base gives next", () => {
    const next = { ...structuredClone(rich), model: "sonnet", extra: { a: [1] } };
    delete next.permissions;
    assert.deepEqual(applySettingsChanges(rich, diffSettings(rich, next)), next);
  });
});

describe("syncSettings", () => {
  let home;
  let defaultDir;
  let configDir;
  let profileRootDir;
  const sourcePath = () => join(defaultDir, "settings.json");
  const homePath = () => join(configDir, "settings.json");
  const basePath = () => join(profileRootDir, "settings.base.json");
  const read = async (path) => JSON.parse(await readFile(path, "utf8"));
  const sync = (provider = "anthropic") => syncSettings({ defaultDir, configDir, profileRootDir, provider });

  beforeEach(async () => {
    home = await tempHome();
    defaultDir = join(home.dir, ".claude");
    profileRootDir = join(home.dir, "profiles", "work");
    configDir = join(profileRootDir, "home");
    await mkdir(defaultDir, { recursive: true });
    await mkdir(configDir, { recursive: true });
  });
  afterEach(() => home.cleanup());

  it("writes the filtered copy and a base snapshot on first sync", async () => {
    await writeFile(sourcePath(), JSON.stringify(rich));
    const result = await sync("zai");
    assert.deepEqual([result.folded, result.preserved, result.error], [[], null, null]);
    assert.equal(result.path, homePath());
    const copy = await read(homePath());
    assert.equal(copy.env.ANTHROPIC_MODEL, undefined);
    assert.equal(copy.env.ANTHROPIC_API_KEY, undefined);
    assert.equal(copy.permissions.allow[0], "Bash");
    assert.deepEqual(await read(basePath()), copy, "the base is what was written");
    assert.deepEqual(await read(sourcePath()), rich, "the default file is untouched");
  });

  it("writes an empty copy when the default has no settings at all, and leaves the default absent", async () => {
    await sync();
    assert.deepEqual(await read(homePath()), {});
    await assert.rejects(stat(sourcePath()), /ENOENT/u);
  });

  it("does not rewrite an unchanged copy", async () => {
    await writeFile(sourcePath(), JSON.stringify(rich));
    await sync();
    const old = new Date(Date.now() - 60_000);
    await utimes(homePath(), old, old);
    await sync();
    assert.equal((await stat(homePath())).mtimeMs, old.getTime());
  });

  it("carries a later change of the default into the profile", async () => {
    await writeFile(sourcePath(), JSON.stringify({ a: 1 }));
    await sync();
    await writeFile(sourcePath(), JSON.stringify({ a: 2, b: 1 }));
    await sync();
    assert.deepEqual(await read(homePath()), { a: 2, b: 1 });
  });

  it("folds a change made inside the profile back, including a nested env key and a deletion", async () => {
    await writeFile(sourcePath(), JSON.stringify({ model: "opus", env: { KEEP: "1", DROP: "2" }, theme: "x" }));
    await sync();
    const edited = await read(homePath());
    edited.model = "sonnet";
    edited.env.ADDED = "3";
    delete edited.env.DROP;
    delete edited.theme;
    await writeFile(homePath(), JSON.stringify(edited));

    const result = await sync();
    assert.deepEqual(result.folded.toSorted(byName), ["env.ADDED", "env.DROP", "model", "theme"]);
    assert.deepEqual(await read(sourcePath()), { model: "sonnet", env: { KEEP: "1", ADDED: "3" } });
    assert.deepEqual(await read(homePath()), { model: "sonnet", env: { KEEP: "1", ADDED: "3" } });
    assert.deepEqual(await read(basePath()), await read(homePath()));
    assert.deepEqual((await sync()).folded, [], "a second sync has nothing left to fold");
  });

  it("keeps a source change made elsewhere while folding a profile change into it", async () => {
    await writeFile(sourcePath(), JSON.stringify({ a: 1, b: 1 }));
    await sync();
    await writeFile(homePath(), JSON.stringify({ a: 1, b: 1, fromProfile: true }));
    await writeFile(sourcePath(), JSON.stringify({ a: 1, b: 1, fromElsewhere: true }));
    await sync();
    assert.deepEqual(await read(sourcePath()), { a: 1, b: 1, fromElsewhere: true, fromProfile: true });
  });

  it("never folds private paths back, for any provider", async () => {
    await writeFile(sourcePath(), JSON.stringify({ model: "opus", env: { KEEP: "1", ANTHROPIC_MODEL: "opus" } }));
    await sync("anthropic");
    const edited = await read(homePath());
    edited.env.ANTHROPIC_API_KEY = "sk-profile";
    edited.env.ANTHROPIC_BASE_URL = "http://elsewhere";
    edited.env.OK = "1";
    await writeFile(homePath(), JSON.stringify(edited));
    const result = await sync("anthropic");
    assert.deepEqual(result.folded, ["env.OK"]);
    const source = await read(sourcePath());
    assert.equal(source.env.ANTHROPIC_API_KEY, undefined);
    assert.equal(source.env.ANTHROPIC_BASE_URL, undefined);
    assert.equal(source.env.OK, "1");
    assert.equal((await read(homePath())).env.ANTHROPIC_API_KEY, undefined, "and the copy is rewritten without it");
  });

  it("never folds a Z.ai profile's model keys or `model` back into the default", async () => {
    await writeFile(sourcePath(), JSON.stringify({ model: "opus", env: { KEEP: "1" } }));
    await sync("zai");
    const edited = await read(homePath());
    edited.model = "glm-5.4";
    edited.env.ANTHROPIC_MODEL = "glm-5.4";
    edited.env.CLAUDE_CODE_SUBAGENT_MODEL = "glm-flash";
    edited.env.API_TIMEOUT_MS = "1";
    edited.env.KEEP = "2";
    await writeFile(homePath(), JSON.stringify(edited));
    const result = await sync("zai");
    assert.deepEqual(result.folded, ["env.KEEP"]);
    assert.deepEqual(await read(sourcePath()), { model: "opus", env: { KEEP: "2" } });
  });

  it("sets an unmanaged profile settings.json aside, once, instead of merging it blind", async () => {
    await writeFile(sourcePath(), JSON.stringify({ a: 1 }));
    await writeFile(homePath(), JSON.stringify({ mine: true }));
    const result = await sync();
    assert.equal(result.preserved, join(profileRootDir, "settings.before-sharing.json"));
    assert.deepEqual(await read(result.preserved), { mine: true });
    assert.deepEqual(await read(homePath()), { a: 1 });
    assert.deepEqual(await read(sourcePath()), { a: 1 }, "nothing leaked into the default");
    assert.equal((await sync()).preserved, null, "managed from now on");
  });

  it("refuses to sync from, or fold into, a default that is not valid JSON", async () => {
    await writeFile(sourcePath(), JSON.stringify({ a: 1 }));
    await sync();
    const base = await readFile(basePath(), "utf8");
    await writeFile(homePath(), JSON.stringify({ a: 1, edited: true }));
    await writeFile(sourcePath(), "{half written");

    const result = await sync();
    assert.match(result.error, /not valid JSON/u);
    assert.deepEqual(result.folded, []);
    assert.equal(await readFile(sourcePath(), "utf8"), "{half written", "the broken file is left for the person");
    assert.deepEqual(await read(homePath()), { a: 1, edited: true }, "the profile's file is untouched");
    assert.equal(await readFile(basePath(), "utf8"), base);
  });

  it("replaces a symlinked profile settings.json with a managed copy and does not write through the link", async () => {
    await writeFile(sourcePath(), JSON.stringify({ a: 1 }));
    await symlink(sourcePath(), homePath());
    await sync();
    assert.equal((await lstat(homePath())).isSymbolicLink(), false);
    assert.deepEqual(await read(homePath()), { a: 1 });
    assert.deepEqual(await read(sourcePath()), { a: 1 });
  });

  it("removes the legacy shared-settings.json", async () => {
    await writeFile(join(profileRootDir, "shared-settings.json"), "{}");
    await sync();
    assert.equal((await readdir(profileRootDir)).includes("shared-settings.json"), false);
  });

  it("keeps the mode of a copy the person tightened", async () => {
    await writeFile(sourcePath(), JSON.stringify({ a: 1 }));
    await sync();
    const { chmod } = await import("node:fs/promises");
    await chmod(homePath(), 0o600);
    await writeFile(sourcePath(), JSON.stringify({ a: 2 }));
    await sync();
    assert.equal((await stat(homePath())).mode & 0o777, 0o600);
  });
});

describe("writeInjectSettings", () => {
  let home;
  let root;
  beforeEach(async () => {
    home = await tempHome();
    root = join(home.dir, "work");
    await mkdir(root, { recursive: true });
  });
  afterEach(() => home.cleanup());

  it("writes nothing when there is nothing to inject", async () => {
    for (const inject of [null, undefined, {}])
      assert.equal(await writeInjectSettings({ profileRootDir: root, inject }), null);
    assert.deepEqual(await readdir(root), []);
  });

  it("names the file by its content: equal injections share a file, different ones do not", async () => {
    const one = { ANTHROPIC_BASE_URL: "http://127.0.0.1:1", ANTHROPIC_AUTH_TOKEN: "t1" };
    const a = await writeInjectSettings({ profileRootDir: root, inject: one });
    const b = await writeInjectSettings({ profileRootDir: root, inject: { ...one } });
    const c = await writeInjectSettings({ profileRootDir: root, inject: { ...one, ANTHROPIC_AUTH_TOKEN: "t2" } });
    assert.match(a, /session-settings-[\da-f]{12}\.json$/u);
    assert.equal(a, b);
    assert.notEqual(a, c);
    assert.deepEqual(JSON.parse(await readFile(a, "utf8")), { env: one });
  });

  it("removes inject files older than seven days, and only those", async () => {
    const stale = await writeInjectSettings({ profileRootDir: root, inject: { A: "1" } });
    const fresh = await writeInjectSettings({ profileRootDir: root, inject: { A: "2" } });
    const middling = await writeInjectSettings({ profileRootDir: root, inject: { A: "3" } });
    const day = 24 * 60 * 60 * 1000;
    await utimes(stale, new Date(Date.now() - 8 * day), new Date(Date.now() - 8 * day));
    await utimes(middling, new Date(Date.now() - 6 * day), new Date(Date.now() - 6 * day));
    await writeFile(join(root, "unrelated.json"), "{}");
    await utimes(join(root, "unrelated.json"), new Date(0), new Date(0));

    const current = await writeInjectSettings({ profileRootDir: root, inject: { A: "4" } });
    const left = new Set(await readdir(root));
    assert.equal(left.has(stale.split("/").at(-1)), false, "older than a week is removed");
    for (const kept of [fresh, middling, current]) assert.ok(left.has(kept.split("/").at(-1)), kept);
    assert.ok(left.has("unrelated.json"), "only inject files are pruned");
  });

  it("never removes the file it is about to return, however old it is", async () => {
    const first = await writeInjectSettings({ profileRootDir: root, inject: { A: "1" } });
    await utimes(first, new Date(0), new Date(0));
    const again = await writeInjectSettings({ profileRootDir: root, inject: { A: "1" } });
    assert.equal(again, first);
    assert.deepEqual(JSON.parse(await readFile(again, "utf8")), { env: { A: "1" } });
  });
});
