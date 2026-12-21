import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";

import {
  accountsPath,
  AUTO_ACCOUNT,
  DEFAULT_ACCOUNT,
  pinFor,
  readAccounts,
  resolveAccount,
  setActive,
  setPin,
} from "../src/active.js";
import { isolatedEnv, tempHome } from "./helpers.js";

describe("accounts.json", () => {
  let home;
  let env;
  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
  });
  afterEach(() => home.cleanup());

  it("defaults to the default login with no pins when nothing was ever written", async () => {
    assert.deepEqual(await readAccounts(env), { active: DEFAULT_ACCOUNT, since: null, pins: {} });
    assert.equal(DEFAULT_ACCOUNT, "claude");
    assert.equal(AUTO_ACCOUNT, "auto");
  });

  it("lives in the zclaude home", () => {
    assert.equal(accountsPath(env), join(home.dir, ".zclaude", "accounts.json"));
  });

  it("tolerates a file of the wrong shape", async () => {
    await mkdir(join(home.dir, ".zclaude"), { recursive: true });
    await writeFile(
      accountsPath(env),
      JSON.stringify({ active: 5, since: 7, pins: { "/a": 3, "": "x", "/b": " work " } }),
    );
    assert.deepEqual(await readAccounts(env), { active: "claude", since: null, pins: { "/b": "work" } });
    await writeFile(accountsPath(env), "not json");
    assert.equal((await readAccounts(env)).active, "claude");
  });

  it("setActive records the account and when, and keeps the pins", async () => {
    await setPin("/proj", "zai", env);
    const next = await setActive("work", env);
    assert.equal(next.active, "work");
    assert.match(next.since, /^\d{4}-\d\d-\d\dT/u);
    const stored = await readAccounts(env);
    assert.equal(stored.active, "work");
    assert.deepEqual(stored.pins, { "/proj": "zai" });
    const raw = await readFile(accountsPath(env), "utf8");
    assert.equal(JSON.parse(raw).active, "work");
  });

  it("setPin pins a folder and clears it with null, keeping the active account", async () => {
    await setActive("work", env);
    const pinned = await setPin("/proj/", "zai", env);
    assert.equal(pinned.dir, "/proj", "the folder is canonicalised");
    assert.deepEqual((await readAccounts(env)).pins, { "/proj": "zai" });
    await setPin("/other", "work", env);
    const cleared = await setPin("/proj", null, env);
    assert.deepEqual(cleared.pins, { "/other": "work" });
    assert.deepEqual((await readAccounts(env)).pins, { "/other": "work" });
    assert.equal((await readAccounts(env)).active, "work");
  });

  it("setPin without a folder is a usage error", async () => {
    await assert.rejects(setPin("", "work", env), /folder is needed/u);
  });
});

describe("pinFor", () => {
  const pins = { "/work": "a", "/work/app": "b", "/work/app/deep": "c" };

  it("picks the deepest pinned folder containing the directory", () => {
    assert.deepEqual(pinFor("/work/app/deep/x/y", pins), { dir: "/work/app/deep", account: "c" });
    assert.deepEqual(pinFor("/work/app/src", pins), { dir: "/work/app", account: "b" });
    assert.deepEqual(pinFor("/work", pins), { dir: "/work", account: "a" });
    assert.deepEqual(pinFor("/work/app", pins), { dir: "/work/app", account: "b" }, "the folder itself counts");
  });

  it("does not match a sibling that merely shares a name prefix", () => {
    assert.equal(pinFor("/work-other/x", pins), null);
    assert.equal(pinFor("/workshop", pins), null);
    assert.deepEqual(pinFor("/work/application", pins), { dir: "/work", account: "a" });
  });

  it("returns null with no pins or no match", () => {
    assert.equal(pinFor("/anywhere", {}), null);
    assert.equal(pinFor("/anywhere", undefined), null);
    assert.equal(pinFor("/elsewhere", pins), null);
  });

  it("treats a root pin as containing everything", () => {
    assert.deepEqual(pinFor("/any/where", { "/": "r" }), { dir: "/", account: "r" });
  });
});

describe("resolveAccount", () => {
  let home;
  let env;
  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
    await setActive("work", env);
    await setPin("/proj", "zai", env);
  });
  afterEach(() => home.cleanup());

  it("an inherited CLAUDE_CONFIG_DIR beats both a pin and the active account", async () => {
    const got = await resolveAccount({ env: { ...env, CLAUDE_CONFIG_DIR: "/x/y" }, cwd: "/proj/sub" });
    assert.deepEqual(got, { source: "inherited", account: null });
  });

  it("a blank CLAUDE_CONFIG_DIR is not inherited", async () => {
    const got = await resolveAccount({ env: { ...env, CLAUDE_CONFIG_DIR: "  " }, cwd: "/proj" });
    assert.equal(got.source, "pin");
  });

  it("a pin beats the active account, and reports the folder that pinned it", async () => {
    assert.deepEqual(await resolveAccount({ env, cwd: "/proj/sub" }), { source: "pin", account: "zai", dir: "/proj" });
  });

  it("falls back to the active account outside every pin", async () => {
    assert.deepEqual(await resolveAccount({ env, cwd: "/elsewhere" }), { source: "active", account: "work" });
  });

  it("with nothing chosen at all, the default login is active", async () => {
    const fresh = await tempHome();
    try {
      assert.deepEqual(await resolveAccount({ env: isolatedEnv(fresh.dir), cwd: "/x" }), {
        source: "active",
        account: "claude",
      });
    } finally {
      await fresh.cleanup();
    }
  });
});
