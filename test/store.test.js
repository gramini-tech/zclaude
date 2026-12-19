import assert from "node:assert/strict";
import { readdir, readFile, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { putRegistered, renameRegistered } from "../src/profiles/registry.js";
import {
  deleteCredential,
  keychainAvailable,
  loadCredential,
  readState,
  saveCredential,
  storePaths,
  writeState,
} from "../src/store.js";
import { isolatedEnv, tempHome } from "./helpers.js";

/** A registered Z.ai profile, whose key lives beside its directory. */
async function zaiProfile(env, name) {
  const dir = join(env.ZCLAUDE_HOME, "profiles", name, "home");
  await putRegistered({ name, provider: "zai", dir }, env);
  return join(env.ZCLAUDE_HOME, "profiles", name);
}

describe("file store", () => {
  let home;
  let env;
  let root;
  before(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
    root = await zaiProfile(env, "glm");
  });
  after(() => home.cleanup());

  it("keychainAvailable is false off macOS or when disabled", () => {
    assert.equal(keychainAvailable({}, "linux"), false);
    assert.equal(keychainAvailable({ ZCLAUDE_NO_KEYCHAIN: "1" }, "darwin"), false);
    assert.equal(keychainAvailable({}, "darwin"), true);
  });

  it("refuses a key that belongs to no profile", async () => {
    await assert.rejects(loadCredential({ env, platform: "linux", profile: "" }), /named profile/u);
  });

  it("saves 0600 in the profile's directory, loads, and deletes", async () => {
    const options = { env, platform: "linux", profile: "glm" };
    assert.equal(await loadCredential(options), null);
    const { location } = await saveCredential(
      { apiKey: "abcdefghijklmnop.secretsecretsecret", email: "a@b.c", keyName: "zclaude" },
      options,
    );
    assert.equal(location, "file");
    assert.equal((await stat(join(root, "zai-credentials.json"))).mode & 0o777, 0o600);
    const loaded = await loadCredential(options);
    assert.equal(loaded.apiKey, "abcdefghijklmnop.secretsecretsecret");
    assert.equal(loaded.source, "file");
    assert.equal(loaded.email, "a@b.c");
    const meta = JSON.parse(await readFile(join(root, "zai-profile.json"), "utf8"));
    assert.equal(meta.location, "file");
    assert.equal("apiKey" in meta, false);
    const { removed } = await deleteCredential(options);
    assert.deepEqual(removed, ["file"]);
    assert.equal(await loadCredential(options), null);
    assert.deepEqual((await deleteCredential(options)).removed, []);
  });

  it("treats a corrupt credentials file as absent", async () => {
    await writeFile(join(root, "zai-credentials.json"), "{not json");
    assert.equal(await loadCredential({ env, platform: "linux", profile: "glm" }), null);
    await deleteCredential({ env, platform: "linux", profile: "glm" });
  });

  it("state survives round trips", async () => {
    await writeState({ lastProfile: "glm" }, env);
    await writeState({ other: 1 }, env);
    assert.deepEqual(await readState(env), { lastProfile: "glm", other: 1 });
    assert.equal(storePaths(env).home, env.ZCLAUDE_HOME);
  });
});

describe("keychain wrapper", () => {
  // isolatedEnv turns the Keychain off; these tests drive a fake one.
  const keychainEnv = (dir) => ({ ...isolatedEnv(dir), ZCLAUDE_NO_KEYCHAIN: "" });
  // One item per profile under the single zclaude service; every call names its account.
  function fakeSecurity(store) {
    const accountOf = (args) => args[args.indexOf("-a") + 1];
    return async (args, { stdinText } = {}) => {
      if (args[0] === "find-generic-password") {
        assert.ok(args.includes("-a"), "a lookup by service alone answers with any item");
        const key = accountOf(args);
        return store.has(key)
          ? { code: 0, stdout: `${store.get(key)}\n`, stderr: "" }
          : { code: 44, stdout: "", stderr: "not found" };
      }
      if (args[0] === "delete-generic-password") {
        const key = accountOf(args);
        if (!store.has(key)) return { code: 44, stdout: "", stderr: "" };
        store.delete(key);
        return { code: 0, stdout: "", stderr: "" };
      }
      if (args[0] === "-i") {
        // Written as hex (credentials/keychain.js), the same as a Claude Code item.
        store.set(
          stdinText.match(/-a "([^"]+)"/u)[1],
          Buffer.from(stdinText.match(/-X ([\da-f]+)/u)[1], "hex").toString("utf8"),
        );
        store.commands = [...(store.commands ?? []), stdinText];
        return { code: 0, stdout: "", stderr: "" };
      }
      return { code: 1, stdout: "", stderr: "unexpected" };
    };
  }

  it("stores through stdin under the profile's directory name, reads back and deletes", async () => {
    const home = await tempHome();
    try {
      const env = keychainEnv(home.dir);
      await zaiProfile(env, "glm");
      const store = new Map();
      const options = { env, platform: "darwin", security: fakeSecurity(store), profile: "glm" };
      const { location } = await saveCredential(
        { apiKey: "abcdefghijklmnop.secretsecretsecret", email: "me@x.y" },
        options,
      );
      assert.equal(location, "keychain");
      assert.match(
        store.commands.at(-1),
        /add-generic-password -U -a "zai:glm" -s "zclaude" -X [\da-f]+/u,
        "the secret reaches `security` as hex over stdin, never in argv",
      );
      const loaded = await loadCredential(options);
      assert.equal(loaded.source, "keychain");
      assert.equal(loaded.apiKey, "abcdefghijklmnop.secretsecretsecret");
      assert.equal(loaded.email, "me@x.y");
      assert.deepEqual((await deleteCredential(options)).removed, ["keychain"]);
      assert.equal(await loadCredential(options), null);
    } finally {
      await home.cleanup();
    }
  });

  it("keeps one key per profile and leaves the others alone", async () => {
    const home = await tempHome();
    try {
      const env = keychainEnv(home.dir);
      await zaiProfile(env, "one");
      await zaiProfile(env, "two");
      const store = new Map();
      const options = { env, platform: "darwin", security: fakeSecurity(store) };
      await saveCredential({ apiKey: "aaaaaaaaaaaaaaaa.aaaaaaaaaaaaaaaa" }, { ...options, profile: "one" });
      await saveCredential({ apiKey: "bbbbbbbbbbbbbbbb.bbbbbbbbbbbbbbbb" }, { ...options, profile: "two" });
      assert.ok(store.has("zai:one") && store.has("zai:two"));
      await deleteCredential({ ...options, profile: "two" });
      assert.ok(store.has("zai:one") && !store.has("zai:two"));
      assert.equal((await loadCredential({ ...options, profile: "one" })).apiKey, "aaaaaaaaaaaaaaaa.aaaaaaaaaaaaaaaa");
    } finally {
      await home.cleanup();
    }
  });

  it("finds a renamed profile's key where it always was", async () => {
    const home = await tempHome();
    try {
      const env = keychainEnv(home.dir);
      await zaiProfile(env, "glm");
      const store = new Map();
      const options = { env, platform: "darwin", security: fakeSecurity(store) };
      await saveCredential({ apiKey: "cccccccccccccccc.cccccccccccccccc" }, { ...options, profile: "glm" });
      await renameRegistered("glm", "plan", env);
      assert.equal((await loadCredential({ ...options, profile: "plan" })).apiKey, "cccccccccccccccc.cccccccccccccccc");
      assert.deepEqual([...store.keys()], ["zai:glm"], "nothing was moved or copied");
    } finally {
      await home.cleanup();
    }
  });

  it("fails when the Keychain refuses, and never puts the key in a file instead", async () => {
    const home = await tempHome();
    try {
      const env = keychainEnv(home.dir);
      await zaiProfile(env, "glm");
      const security = async () => ({ code: 1, stdout: "", stderr: "User interaction is not allowed." });
      const options = { env, platform: "darwin", security, profile: "glm" };
      await assert.rejects(saveCredential({ apiKey: "abcdefghijklmnop.secretsecretsecret" }, options));
      await assert.rejects(loadCredential(options));
      const paths = await readdir(join(env.ZCLAUDE_HOME), { recursive: true });
      assert.ok(
        paths.every((path) => !path.endsWith("credentials.json")),
        "no key file anywhere",
      );
    } finally {
      await home.cleanup();
    }
  });
});
