/* eslint-disable unicorn/max-nested-calls, unicorn/no-top-level-assignment-in-function -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// A Claude account's synced one-year token, and how a machine with no login of
// its own for that account runs on it: installed as the profile's login, never
// through the environment, and never over a real login.

import assert from "node:assert/strict";
import { mkdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { writeSecret } from "../src/sync/secrets.js";
import { installSyncedLogin, isSyncedLogin, loginBlob, syncedToken, tokenGaps } from "../src/sync/tokens.js";
import { isolatedEnv, tempHome } from "./helpers.js";

const NOW = 1_800_000_000_000;
const DAY = 86_400_000;
const TOKEN = "sk-ant-oat01-synctoken0000000000000000";
const LINUX = "linux";

let home;
let env;
let dir;
/** A Claude profile's record as the registry keeps it, on a machine that received it through sync. */
let record;

before(async () => {
  home = await tempHome();
  env = isolatedEnv(home.dir);
  dir = join(home.dir, ".zclaude", "profiles", "acct", "home");
  await mkdir(dir, { recursive: true, mode: 0o700 });
  record = { name: "acct", provider: "anthropic", dir };
});
after(async () => home.cleanup());

async function store(token, expiresAt = new Date(NOW + 200 * DAY).toISOString()) {
  await writeSecret("token:acct", JSON.stringify({ token, createdAt: new Date(NOW).toISOString(), expiresAt }), {
    env,
    platform: LINUX,
  });
}

describe("syncedToken", () => {
  it("is null when nothing is stored, and stays null when the store is unreadable", async () => {
    assert.equal(await syncedToken("acct", { env, now: NOW }), null);
    assert.equal(await syncedToken("nobody", { env, now: NOW }), null);
    await writeSecret("token:broken", "{not json", { env, platform: LINUX });
    assert.equal(await syncedToken("broken", { env, now: NOW }), null);
    await writeSecret("token:empty", JSON.stringify({ expiresAt: "later" }), { env, platform: LINUX });
    assert.equal(await syncedToken("empty", { env, now: NOW }), null, "no token in the record");
  });

  it("is the token with its expiry while it has time left", async () => {
    const expiresAt = new Date(NOW + 200 * DAY).toISOString();
    await store(TOKEN, expiresAt);
    assert.deepEqual(await syncedToken("acct", { env, now: NOW }), { token: TOKEN, expiresAt });
    await store(TOKEN, "not a date");
    assert.deepEqual(await syncedToken("acct", { env, now: NOW }), { token: TOKEN, expiresAt: "not a date" });
  });

  it("is null once the token has expired", async () => {
    await store(TOKEN, new Date(NOW - 1).toISOString());
    assert.equal(await syncedToken("acct", { env, now: NOW }), null);
    await store(TOKEN, new Date(NOW).toISOString());
    assert.equal(await syncedToken("acct", { env, now: NOW }), null, "the expiry instant is already over");
    await store(TOKEN, new Date(NOW + 1).toISOString());
    assert.equal((await syncedToken("acct", { env, now: NOW })).token, TOKEN);
  });
});

describe("loginBlob", () => {
  it("is the login Claude Code reads: the token, no refresh token, inference only, marked as ours", () => {
    const expiresAt = new Date(NOW + 100 * DAY).toISOString();
    const blob = loginBlob(TOKEN, expiresAt, NOW);
    assert.deepEqual(blob, {
      claudeAiOauth: {
        accessToken: TOKEN,
        refreshToken: "",
        expiresAt: NOW + 100 * DAY,
        scopes: ["user:inference"],
        subscriptionType: null,
      },
      zclaudeSynced: true,
    });
    assert.equal(isSyncedLogin(blob), true);
  });

  it("gives a token with no readable expiry a year from now", () => {
    assert.equal(loginBlob(TOKEN, null, NOW).claudeAiOauth.expiresAt, NOW + 365 * DAY);
    assert.equal(loginBlob(TOKEN, "whenever", NOW).claudeAiOauth.expiresAt, NOW + 365 * DAY);
    assert.equal(loginBlob(TOKEN, undefined, NOW).claudeAiOauth.expiresAt, NOW + 365 * DAY);
  });
});

describe("isSyncedLogin", () => {
  const real = {
    claudeAiOauth: { accessToken: "sk-ant-oat01-real", refreshToken: "sk-ant-rt01-real", expiresAt: NOW },
  };

  it("is true only for a login this module installed: marked, and with no refresh token", () => {
    assert.equal(isSyncedLogin(real), false, "a real login");
    assert.equal(isSyncedLogin({ ...real, zclaudeSynced: true }), false, "marked, but it has a refresh token");
    assert.equal(isSyncedLogin({ ...loginBlob(TOKEN, null, NOW), zclaudeSynced: false }), false);
    assert.equal(isSyncedLogin({ ...loginBlob(TOKEN, null, NOW), zclaudeSynced: undefined }), false);
    assert.equal(isSyncedLogin(loginBlob(TOKEN, null, NOW)), true);
    assert.equal(isSyncedLogin(null), false);
    assert.equal(isSyncedLogin(""), false);
  });
});

describe("installSyncedLogin", () => {
  const file = () => join(dir, ".credentials.json");
  const clear = async () => {
    await writeFile(join(home.dir, ".zclaude", "sync", "secrets.json"), "{}\n");
    await rm(file(), { force: true });
  };

  it("does nothing for a profile that is not a Claude account", async () => {
    await store(TOKEN);
    assert.equal(
      await installSyncedLogin({ name: "gpu", provider: "vllm", dir: null }, { env, platform: LINUX, now: NOW }),
      "not-claude",
    );
    assert.equal(
      await installSyncedLogin({ name: "acct", provider: "anthropic" }, { env, platform: LINUX, now: NOW }),
      "not-claude",
    );
    assert.equal(await installSyncedLogin(null, { env, platform: LINUX, now: NOW }), "not-claude");
  });

  it("does nothing without a stored token, or with one that has expired", async () => {
    await clear();
    assert.equal(await installSyncedLogin(record, { env, platform: LINUX, now: NOW }), "no-token");
    await store(TOKEN, new Date(NOW - DAY).toISOString());
    assert.equal(await installSyncedLogin(record, { env, platform: LINUX, now: NOW }), "no-token");
    await assert.rejects(stat(file()));
  });

  it("writes the login into the profile's credential file, for the user alone", async () => {
    await clear();
    await store(TOKEN, new Date(NOW + 100 * DAY).toISOString());
    assert.equal(await installSyncedLogin(record, { env, platform: LINUX, now: NOW }), "installed");
    const text = await readFile(file(), "utf8");
    assert.equal(text, `${JSON.stringify(loginBlob(TOKEN, new Date(NOW + 100 * DAY).toISOString(), NOW))}\n`);
    if (process.platform !== "win32") assert.equal((await stat(file())).mode & 0o777, 0o600);
  });

  it("makes the profile's directory when it is not there yet", async () => {
    await rm(dir, { recursive: true, force: true });
    await store(TOKEN);
    assert.equal(await installSyncedLogin(record, { env, platform: LINUX, now: NOW }), "installed");
    assert.equal(JSON.parse(await readFile(file(), "utf8")).claudeAiOauth.accessToken, TOKEN);
  });

  it("leaves a real login byte-identical", async () => {
    const real = `${JSON.stringify({
      claudeAiOauth: { accessToken: "sk-ant-oat01-real", refreshToken: "sk-ant-rt01-real", expiresAt: NOW },
    })}\n`;
    await writeFile(file(), real);
    assert.equal(await installSyncedLogin(record, { env, platform: LINUX, now: NOW }), "own-login");
    assert.equal(await readFile(file(), "utf8"), real);
  });

  it("replaces an earlier synced login with the newer token", async () => {
    const older = `${JSON.stringify(loginBlob("sk-ant-oat01-older", new Date(NOW - 2 * DAY).toISOString(), NOW - 300 * DAY))}\n`;
    await writeFile(file(), older);
    assert.equal(await installSyncedLogin(record, { env, platform: LINUX, now: NOW }), "installed");
    const installed = JSON.parse(await readFile(file(), "utf8"));
    assert.equal(installed.claudeAiOauth.accessToken, TOKEN);
    assert.equal(isSyncedLogin(installed), true);
    assert.notEqual(await readFile(file(), "utf8"), older);
  });

  it("takes the file path on darwin too when the Keychain is turned off", async () => {
    await clear();
    await store(TOKEN);
    // The test process is on darwin, where a Keychain is real: only the flag keeps this off it.
    assert.equal(env.ZCLAUDE_NO_KEYCHAIN, "1");
    const noKeychain = { ...env, ZCLAUDE_NO_KEYCHAIN: "1" };
    assert.equal(await installSyncedLogin(record, { env: noKeychain, platform: "darwin", now: NOW }), "installed");
    assert.equal(JSON.parse(await readFile(file(), "utf8")).claudeAiOauth.accessToken, TOKEN);
  });

  it("uses the Keychain where there is one, under the profile's own service, and keeps a real item", async () => {
    /** A Keychain in memory, answering the `security` commands the store runs. */
    const items = new Map();
    const security = async (args, options = {}) => {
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
      }
      return { code: 0, stdout: "", stderr: "" };
    };
    // A Mac with a Keychain. Every call below passes the fake runner: none reaches the real one.
    const mac = {
      env: { HOME: home.dir, ZCLAUDE_HOME: env.ZCLAUDE_HOME, PATH: "", USER: "tester" },
      platform: "darwin",
      security,
      now: NOW,
    };
    const service = "Claude Code-credentials-abcdef12";
    const profile = { ...record, credentialService: service };

    await rm(file(), { force: true });
    assert.equal(
      await installSyncedLogin(profile, mac),
      "no-token",
      "the token is in the file store, which this Mac does not read",
    );
    await writeSecret(
      "token:acct",
      JSON.stringify({ token: TOKEN, expiresAt: new Date(NOW + 100 * DAY).toISOString() }),
      mac,
    );
    assert.ok(items.get("zclaude-claude-token-acct"), "the token itself is a Keychain item here");
    assert.equal(await installSyncedLogin(profile, mac), "installed");
    assert.equal(JSON.parse(items.get(service)).claudeAiOauth.accessToken, TOKEN);
    await assert.rejects(stat(file()), "nothing is written to the file when the Keychain is used");

    items.set(service, JSON.stringify({ claudeAiOauth: { accessToken: "real", refreshToken: "rt", expiresAt: NOW } }));
    assert.equal(await installSyncedLogin(profile, mac), "own-login");
    assert.equal(JSON.parse(items.get(service)).claudeAiOauth.accessToken, "real");

    const newer = "sk-ant-oat01-newer000000000000000000000";
    await writeSecret(
      "token:acct",
      JSON.stringify({ token: newer, expiresAt: new Date(NOW + 200 * DAY).toISOString() }),
      mac,
    );
    assert.equal(await installSyncedLogin(profile, mac), "own-login", "a real login is still kept, whatever the token");
    items.set(
      service,
      JSON.stringify(loginBlob("sk-ant-oat01-older", new Date(NOW - DAY).toISOString(), NOW - 300 * DAY)),
    );
    assert.equal(
      await installSyncedLogin(profile, mac),
      "installed",
      "an earlier synced login gives way to the newer token",
    );
    assert.equal(JSON.parse(items.get(service)).claudeAiOauth.accessToken, newer);
  });
});

describe("tokenGaps", () => {
  const NOW = Date.parse("2026-12-19T00:00:00.000Z");
  const claude = { provider: "anthropic" };
  const keys = new Map([
    ["profile/a", claude],
    ["profile/b", claude],
    ["profile/c", claude],
    ["profile/glm", { provider: "zai" }],
    ["secret/b", { kind: "claude-token", expiresAt: "2027-01-05T00:00:00.000Z" }],
    ["secret/c", { kind: "claude-token", expiresAt: "2027-12-19T00:00:00.000Z" }],
  ]);

  it("names the Claude accounts with no token, and those whose year ends within 30 days; others are not Claude's", () => {
    assert.deepEqual(tokenGaps(keys, NOW), { missing: ["a"], expiring: ["b"] });
    assert.deepEqual(tokenGaps(new Map(), NOW), { missing: [], expiring: [] });
  });
});
