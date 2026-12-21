// Folding the quota headers that arrive on a routed response into the cache.
//
// These headers come back on every Max response, so a routed session produces a
// fresh reading of its own account for free. The rule this pins is that it is a
// merge: the headers know two percentages and nothing else, and overwriting the
// cached entry with them would erase the scoped limits, the credit balance and
// the weekly reset time that only the usage endpoint reports.

import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, describe, it } from "node:test";

import { observeUsage, readCache, usagePath } from "../src/usage/index.js";
import { readQuotaHeaders } from "../src/router/retry.js";

const home = await mkdtemp(join(tmpdir(), "zclaude-observe-"));
const env = { ...process.env, ZCLAUDE_HOME: home, HOME: home };
const NOW = 1_700_000_000_000;

after(async () => {
  await rm(home, { recursive: true, force: true });
});

// Entries are filed by account. A slot with no identity file is signed out, and
// is filed as `slot:<name>`; these cases use one so the key is easy to read.
const write = async (accounts) => {
  await mkdir(home, { recursive: true });
  await writeFile(usagePath(env), JSON.stringify({ version: 2, accounts, backoffUntil: 0 }), "utf8");
};

const work = { name: "work", provider: "anthropic", dir: join(home, "profiles", "work") };

/** Sign a config directory (or the default login's ~/.claude.json) in to an account. */
async function signIn(path, accountUuid, organizationUuid) {
  await mkdir(join(path, ".."), { recursive: true });
  await writeFile(path, JSON.stringify({ oauthAccount: { accountUuid, organizationUuid } }), "utf8");
}
const identityOf = (record) => join(record.dir, ".claude.json");
const DEFAULT_IDENTITY = join(home, ".claude.json");
const defaultLogin = {
  name: "claude",
  provider: "anthropic",
  dir: join(home, ".claude"),
  configPath: DEFAULT_IDENTITY,
};
const reading = { fiveHour: { pct: 41, resetsAt: null }, weekly: { pct: 12 }, fetchedAt: NOW };

describe("observeUsage", () => {
  it("does nothing without a record or without numbers", async () => {
    assert.equal(await observeUsage(null, { fiveHour: { pct: 5 } }, { env, now: NOW }), null);
    assert.equal(await observeUsage({ name: "" }, { fiveHour: { pct: 5 } }, { env, now: NOW }), null);
    assert.equal(await observeUsage(work, null, { env, now: NOW }), null);
    assert.equal(await observeUsage(work, { fiveHour: null, weekly: null }, { env, now: NOW }), null);
  });

  it("writes a reading for a profile the cache has never seen", async () => {
    await write({});
    const merged = await observeUsage(
      work,
      { fiveHour: { pct: 41, resetsAt: "2026-01-01T00:00:00.000Z" }, weekly: { pct: 12 }, fetchedAt: NOW },
      { env, now: NOW },
    );
    assert.equal(merged.fiveHour.pct, 41);
    assert.equal(merged.weekly.pct, 12);
    assert.equal(merged.source, "headers");
    const onDisk = await readCache(env);
    assert.equal(onDisk.accounts["slot:work"].fiveHour.pct, 41);
  });

  it("keeps what only the endpoint knows, rather than replacing the entry", async () => {
    await write({
      "slot:work": {
        state: "ok",
        fiveHour: { pct: 10, resetsAt: "2026-01-01T00:00:00.000Z" },
        weekly: { pct: 4, resetsAt: "2026-01-07T00:00:00.000Z" },
        scoped: [{ name: "Opus", pct: 80 }],
        credits: { amount: 500, currency: "USD" },
        fetchedAt: NOW - 60_000,
      },
    });
    const merged = await observeUsage(
      work,
      { fiveHour: { pct: 55, resetsAt: null }, weekly: { pct: 9 }, fetchedAt: NOW },
      { env, now: NOW },
    );
    assert.equal(merged.fiveHour.pct, 55, "the fresher percentage wins");
    assert.equal(merged.fiveHour.resetsAt, "2026-01-01T00:00:00.000Z", "a reset time the headers omit is kept");
    assert.equal(merged.weekly.pct, 9);
    assert.equal(merged.weekly.resetsAt, "2026-01-07T00:00:00.000Z", "the weekly header carries no reset time");
    assert.deepEqual(merged.scoped, [{ name: "Opus", pct: 80 }], "scoped limits are endpoint-only");
    assert.deepEqual(merged.credits, { amount: 500, currency: "USD" });
  });

  it("does not let a late response overwrite a fresher reading", async () => {
    await write({ "slot:work": { state: "ok", fiveHour: { pct: 70 }, fetchedAt: NOW } });
    const skipped = await observeUsage(work, { fiveHour: { pct: 3 }, fetchedAt: NOW - 30_000 }, { env, now: NOW });
    assert.equal(skipped, null);
    assert.equal((await readCache(env)).accounts["slot:work"].fiveHour.pct, 70);
  });

  it("takes exactly what the router reads off a real response", async () => {
    // The shapes on both sides of this are the point: `readQuotaHeaders` is the
    // producer and this is the consumer, and they are in different modules.
    await write({});
    const headers = new Headers({
      "anthropic-ratelimit-unified-5h-utilization": "0.62",
      "anthropic-ratelimit-unified-7d-utilization": "0.18",
      "anthropic-ratelimit-unified-5h-reset": "1800000000",
      "anthropic-ratelimit-unified-status": "allowed",
    });
    const observed = readQuotaHeaders(headers, NOW);
    assert.ok(observed, "the router reads something from these headers");
    const merged = await observeUsage(work, observed, { env, now: NOW });
    assert.ok(merged.fiveHour.pct > 0);
    assert.ok(merged.weekly.pct > 0);
    assert.match(await readFile(usagePath(env), "utf8"), /"source": "headers"/u);
  });
});

describe("observeUsage files by account", () => {
  const ACCOUNT_A = "aaaa/orga";
  const ACCOUNT_B = "bbbb/orgb";

  it("files a reading under the account the slot holds, not under the slot's name", async () => {
    await write({});
    await signIn(identityOf(work), "aaaa", "orga");
    await observeUsage(work, reading, { env, now: NOW });
    const cache = await readCache(env);
    assert.deepEqual(Object.keys(cache.accounts), [ACCOUNT_A]);
    assert.equal(cache.accounts[ACCOUNT_A].fiveHour.pct, 41);
  });

  it("a default login re-signed to another account lands on the new account and leaves the old one's numbers alone", async () => {
    await write({});
    await signIn(DEFAULT_IDENTITY, "aaaa", "orga");
    await observeUsage(defaultLogin, { ...reading, fiveHour: { pct: 80, resetsAt: null } }, { env, now: NOW });

    // Something outside zclaude signs the slot in to another account.
    await signIn(DEFAULT_IDENTITY, "bbbb", "orgb");
    await observeUsage(defaultLogin, { ...reading, fiveHour: { pct: 3, resetsAt: null } }, { env, now: NOW + 1000 });

    const { accounts } = await readCache(env);
    assert.equal(accounts[ACCOUNT_A].fiveHour.pct, 80, "the old account keeps what it had");
    assert.equal(accounts[ACCOUNT_B].fiveHour.pct, 3, "the new account starts from its own reading");
    assert.equal(accounts["slot:claude"], undefined, "nothing is filed under the slot");
  });

  it("merges into the entry the other name on the same account already filed", async () => {
    await write({});
    await signIn(identityOf(work), "aaaa", "orga");
    await signIn(DEFAULT_IDENTITY, "aaaa", "orga");
    await observeUsage(
      work,
      { ...reading, fiveHour: { pct: 20, resetsAt: "2026-01-01T00:00:00.000Z" } },
      { env, now: NOW },
    );
    await observeUsage(
      defaultLogin,
      { fiveHour: { pct: 30, resetsAt: null }, weekly: null, fetchedAt: NOW + 1 },
      { env, now: NOW + 1 },
    );
    const { accounts } = await readCache(env);
    assert.deepEqual(Object.keys(accounts), [ACCOUNT_A], "one account, one entry");
    assert.equal(accounts[ACCOUNT_A].fiveHour.pct, 30);
    assert.equal(accounts[ACCOUNT_A].fiveHour.resetsAt, "2026-01-01T00:00:00.000Z");
  });

  it("two accounts of one address (same accountUuid, other organisation) are two entries", async () => {
    await write({});
    const personal = { name: "personal", provider: "anthropic", dir: join(home, "profiles", "personal") };
    await signIn(identityOf(work), "aaaa", "orga");
    await signIn(identityOf(personal), "aaaa", "orgp");
    await observeUsage(work, reading, { env, now: NOW });
    await observeUsage(personal, reading, { env, now: NOW });
    assert.deepEqual(
      Object.keys((await readCache(env)).accounts).toSorted((a, b) => a.localeCompare(b)),
      ["aaaa/orga", "aaaa/orgp"],
    );
  });

  it("files a Z.ai reading as zai:<name>", async () => {
    await write({});
    await observeUsage({ name: "glm", provider: "zai" }, reading, { env, now: NOW });
    assert.deepEqual(Object.keys((await readCache(env)).accounts), ["zai:glm"]);
  });
});
