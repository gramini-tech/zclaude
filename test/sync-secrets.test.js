/* eslint-disable unicorn/max-nested-calls, unicorn/no-top-level-assignment-in-function -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// What sync keeps on this machine's own secret store: the Google sign-in and
// the vault key (never uploaded) and each Claude account's token. The file
// store where there is no Keychain, and the Keychain through a fake `security`
// runner: the real one is never touched.

import assert from "node:assert/strict";
import { readFile, rm, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { changeMarkPath, readSecret, removeSecret, serviceOf, writeSecret } from "../src/sync/secrets.js";
import { isolatedEnv, tempHome } from "./helpers.js";

const LINUX = "linux";

let home;
let env;
let secretsFile;

before(async () => {
  home = await tempHome();
  env = isolatedEnv(home.dir);
  secretsFile = join(env.ZCLAUDE_HOME, "sync", "secrets.json");
});
after(async () => home.cleanup());

/** A Keychain in memory, answering the `security` commands the store runs; every call is recorded. */
function fakeKeychain() {
  const items = new Map();
  const calls = [];
  const security = async (args, options = {}) => {
    calls.push(args[0] === "-i" ? ["-i", options.stdinText.trim()] : args);
    const at = (flag) => args[args.indexOf(flag) + 1];
    if (args[0] === "find-generic-password") {
      const found = items.get(at("-s"));
      if (found === undefined) return { code: 44, stdout: "", stderr: "" };
      return { code: 0, stdout: args.includes("-w") ? `${found}\n` : "attrs\n", stderr: "" };
    }
    if (args[0] === "-i") {
      const [, hex] = /-X ([0-9a-f]+)/u.exec(options.stdinText);
      const [, service] = /-s "([^"]+)"/u.exec(options.stdinText);
      items.set(service, Buffer.from(hex, "hex").toString("utf8"));
    } else if (args[0] === "delete-generic-password") items.delete(at("-s"));
    return { code: 0, stdout: "", stderr: "" };
  };
  return { items, calls, security };
}

/** An environment on a Mac with a Keychain; every call made with it must carry the fake runner. */
const darwin = (security) => ({
  env: { HOME: home.dir, ZCLAUDE_HOME: env.ZCLAUDE_HOME, PATH: "", USER: "tester" },
  platform: "darwin",
  security,
});

describe("serviceOf", () => {
  it("names the Keychain service of each secret", () => {
    assert.equal(serviceOf("google"), "zclaude-sync-google");
    assert.equal(serviceOf("vault"), "zclaude-sync-vault");
    assert.equal(serviceOf("token:work"), "zclaude-claude-token-work");
    assert.throws(() => serviceOf("passphrase"), /No secret named passphrase/u);
  });
});

describe("the file store", () => {
  it("writes the first secret into a fresh home, making its directory", async () => {
    await assert.rejects(stat(env.ZCLAUDE_HOME));
    assert.equal(await writeSecret("google", '{"refreshToken":"r"}', { env, platform: LINUX }), "file");
    assert.equal((await stat(join(env.ZCLAUDE_HOME, "sync"))).mode & 0o777, 0o700);
    assert.equal((await stat(secretsFile)).mode & 0o777, 0o600);
    assert.equal(JSON.parse(await readFile(secretsFile, "utf8")).google, '{"refreshToken":"r"}');
    assert.equal(await readSecret("google", { env, platform: LINUX }), '{"refreshToken":"r"}');
    assert.equal(await readSecret("vault", { env, platform: LINUX }), null);
  });

  it("keeps the other secrets when one is added or removed, and a missing one removes cleanly", async () => {
    assert.equal(await writeSecret("vault", "key-1", { env, platform: LINUX }), "file");
    assert.deepEqual(
      Object.keys(JSON.parse(await readFile(secretsFile, "utf8"))).toSorted((a, b) => a.localeCompare(b, "en")),
      ["google", "vault"],
    );
    await removeSecret("google", { env, platform: LINUX });
    assert.deepEqual(JSON.parse(await readFile(secretsFile, "utf8")), { vault: "key-1" });
    await removeSecret("google", { env, platform: LINUX });
    assert.equal(await readSecret("google", { env, platform: LINUX }), null);
    await writeSecret("vault", "key-2", { env, platform: LINUX });
    assert.equal(await readSecret("vault", { env, platform: LINUX }), "key-2", "a write replaces the earlier one");
  });

  it("reads nothing from a damaged file rather than failing a round", async () => {
    await writeFile(secretsFile, "{torn");
    assert.equal(await readSecret("vault", { env, platform: LINUX }), null);
    await rm(secretsFile);
  });
});

describe("the change mark", () => {
  it("is touched for a Claude account's token, and for nothing else", async () => {
    const mark = changeMarkPath(env);
    await rm(mark, { force: true });
    await writeSecret("google", "g", { env, platform: LINUX });
    await writeSecret("vault", "v", { env, platform: LINUX });
    await assert.rejects(stat(mark), "the sign-in and the vault key are not synced");
    await writeSecret("token:work", "t-1", { env, platform: LINUX });
    const first = await readFile(mark, "utf8");
    assert.ok(Date.parse(first));
    await removeSecret("token:work", { env, platform: LINUX });
    assert.notEqual(await readFile(mark, "utf8"), first, "a removal changes it too");
  });
});

describe("the Keychain", () => {
  it("holds the secrets on darwin, through the runner, and no file is written", async () => {
    const keychain = fakeKeychain();
    const store = darwin(keychain.security);
    await rm(secretsFile, { force: true });
    assert.equal(await writeSecret("vault", "vault-secret", store), "keychain");
    assert.equal(keychain.items.get("zclaude-sync-vault"), "vault-secret");
    await assert.rejects(stat(secretsFile));
    assert.equal(await readSecret("vault", store), "vault-secret");
    assert.equal(await readSecret("google", store), null, "an item that is not there");
    await removeSecret("vault", store);
    assert.equal(await readSecret("vault", store), null);
    assert.ok(keychain.calls.some((call) => call[0] === "delete-generic-password"));
    const looks = keychain.calls.filter((call) => call[0] === "find-generic-password");
    assert.ok(looks.length > 0);
    for (const call of looks)
      assert.deepEqual(call.slice(1, 3), ["-a", "tester"], "under the signed-in OS user's account");
  });
});
