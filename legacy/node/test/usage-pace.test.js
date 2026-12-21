// How often zclaude asks the usage endpoint, across every process on a machine.

import assert from "node:assert/strict";
import { join } from "node:path";
import { describe, it } from "node:test";

import { readCache, usageFor, usageForAll } from "../src/usage/index.js";
import { BUCKET, CLAIM_MS, POLL_MS, RETRY_MS, bucketAt, claimed, mayLookUp } from "../src/usage/pace.js";
import { claudeCredentialService } from "../src/profiles/keychain-name.js";
import { tempHome } from "./helpers.js";

const NOW = 1_800_000_000_000;
const USAGE_BODY = {
  five_hour: { utilization: 12, resets_at: "2026-09-17T18:00:00Z" },
  seven_day: { utilization: 61, resets_at: "2026-09-21T00:00:00Z" },
};
const credential = () =>
  JSON.stringify({
    claudeAiOauth: {
      accessToken: "sk-ant-oat-aaaa",
      refreshToken: "sk-ant-ort-bbbb",
      expiresAt: NOW + 3_600_000,
      refreshTokenExpiresAt: NOW + 30 * 86_400_000,
      scopes: ["user:inference"],
      subscriptionType: "max",
    },
  });

function keychain(blobByService) {
  return async (args) => {
    const at = (flag) => args[args.indexOf(flag) + 1];
    if (args[0] === "find-generic-password") {
      const found = blobByService.get(at("-s"));
      if (!found) return { code: 44, stdout: "", stderr: "" };
      return { code: 0, stdout: args.includes("-w") ? `${found}\n` : "attrs\n", stderr: "" };
    }
    return { code: 0, stdout: "", stderr: "" };
  };
}

/** A machine with `count` signed-in profiles, each its own account (filed as slot:<name>). */
async function machine(count) {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude"), USER: "tester" };
  const blobs = new Map();
  const records = [];
  for (let index = 0; index < count; index += 1) {
    const dir = join(home.dir, `p${index}`);
    blobs.set(claudeCredentialService(dir), credential());
    records.push({ name: `p${index}`, provider: "anthropic", dir });
  }
  return { home, env, records, security: keychain(blobs) };
}

/** A fetch that counts calls and answers with `respond`, after `delayMs`. */
function counting(respond = () => Response.json(USAGE_BODY), delayMs = 0) {
  const impl = async () => {
    impl.calls += 1;
    if (delayMs > 0) {
      await new Promise((resolve) => {
        setTimeout(resolve, delayMs);
      });
    }
    return respond();
  };
  impl.calls = 0;
  return impl;
}

describe("the rules, as pure functions", () => {
  const base = () => ({ accounts: {}, claims: {}, buckets: {}, backoffUntil: 0 });

  it("an empty bucket starts full, refills one token per refill period, and never past capacity", () => {
    assert.deepEqual(bucketAt(undefined, NOW), { tokens: BUCKET.capacity, at: NOW });
    assert.equal(bucketAt({ tokens: 0, at: NOW }, NOW + BUCKET.refillMs).tokens, 1);
    assert.equal(bucketAt({ tokens: 0, at: NOW }, NOW + 1000 * BUCKET.refillMs).tokens, BUCKET.capacity);
    assert.equal(bucketAt({ tokens: 2, at: NOW }, NOW - 5000).tokens, 2, "a clock that went back refills nothing");
  });

  it("allows a first lookup, and claiming it spends one token and stands for CLAIM_MS", () => {
    const cache = base();
    assert.deepEqual(mayLookUp(cache, "a", "anthropic", { now: NOW }), { ok: true, why: null });
    const after = claimed(cache, "a", "anthropic", NOW);
    assert.equal(after.buckets.anthropic.tokens, BUCKET.capacity - 1);
    assert.deepEqual(after.claims.a, { until: NOW + CLAIM_MS, at: NOW });
    assert.deepEqual(after.accounts, {}, "a claim never lands among the numbers");
    assert.equal(mayLookUp(after, "a", "anthropic", { now: NOW + 1 }).why, "another zclaude is reading it now");
    assert.equal(mayLookUp(after, "a", "anthropic", { now: NOW + 1, force: true }).ok, false, "not even forced");
  });

  it("holds a fresh reading until POLL_MS, unless forced", () => {
    const cache = { ...base(), accounts: { a: { state: "ok", fetchedAt: NOW } } };
    assert.equal(mayLookUp(cache, "a", "anthropic", { now: NOW + POLL_MS - 1 }).why, "read recently");
    assert.equal(mayLookUp(cache, "a", "anthropic", { now: NOW + POLL_MS - 1, force: true }).ok, true);
    assert.equal(mayLookUp(cache, "a", "anthropic", { now: NOW + POLL_MS }).ok, true);
  });

  it("holds a retry for RETRY_MS after a failed attempt, unless forced, but not after a success", () => {
    const failed = {
      ...base(),
      accounts: { a: { fetchedAt: NOW - POLL_MS * 2 } },
      claims: { a: { until: 0, at: NOW } },
    };
    assert.equal(mayLookUp(failed, "a", "anthropic", { now: NOW + RETRY_MS - 1 }).why, "the last attempt failed");
    assert.equal(mayLookUp(failed, "a", "anthropic", { now: NOW + RETRY_MS }).ok, true);
    assert.equal(mayLookUp(failed, "a", "anthropic", { now: NOW + 1, force: true }).ok, true);
    const succeeded = { ...base(), accounts: { a: { fetchedAt: NOW } }, claims: { a: { until: 0, at: NOW } } };
    assert.equal(mayLookUp(succeeded, "a", "anthropic", { now: NOW + POLL_MS }).ok, true);
  });

  it("holds every lookup, forced or not, during the endpoint's own pause, per account or machine-wide", () => {
    const own = { ...base(), accounts: { a: { backoffUntil: NOW + 10 } } };
    const machineWide = { ...base(), backoffUntil: NOW + 10 };
    for (const cache of [own, machineWide]) {
      assert.equal(mayLookUp(cache, "a", "anthropic", { now: NOW, force: true }).why, "the endpoint asked for a pause");
    }
  });

  it("holds every lookup, forced or not, once the endpoint's budget is spent, and each endpoint has its own", () => {
    const cache = { ...base(), buckets: { anthropic: { tokens: 0.5, at: NOW } } };
    assert.equal(
      mayLookUp(cache, "a", "anthropic", { now: NOW, force: true }).why,
      "the machine's request budget is spent",
    );
    assert.equal(mayLookUp(cache, "a", "zai", { now: NOW }).ok, true);
  });
});

describe("lookups through the shared cache", () => {
  it("two callers asking for one account at once make one request, and the other is served without one", async () => {
    const m = await machine(1);
    try {
      const fetchImpl = counting(undefined, 50);
      const ask = () => usageFor(m.records[0], { env: m.env, security: m.security, fetchImpl, now: NOW });
      const [first, second] = await Promise.all([ask(), ask()]);
      assert.equal(fetchImpl.calls, 1);
      // The other caller found the claim standing (no numbers yet, and it says
      // why) or, having waited on the lock past the first lookup, the fresh
      // reading. Either way it made no request of its own.
      const other = first.state === "ok" && second.state !== "ok" ? second : first;
      assert.ok(["ok", "throttled"].includes(other.state), other.state);
    } finally {
      await m.home.cleanup();
    }
  });

  it("a burst over many accounts never makes more requests than the bucket holds, and the rest follow at its rate", async () => {
    const m = await machine(12);
    try {
      const fetchImpl = counting();
      await usageForAll(m.records, { env: m.env, security: m.security, fetchImpl, now: NOW });
      assert.equal(fetchImpl.calls, BUCKET.capacity);
      await usageForAll(m.records, { env: m.env, security: m.security, fetchImpl, now: NOW + 1000 });
      assert.equal(fetchImpl.calls, BUCKET.capacity, "a second later: nothing more");
      await usageForAll(m.records, { env: m.env, security: m.security, fetchImpl, now: NOW + BUCKET.refillMs });
      assert.equal(fetchImpl.calls, BUCKET.capacity + 1, "one refill period: one more account");
      const cache = await readCache(m.env);
      assert.equal(Object.values(cache.accounts).filter((one) => one.state === "ok").length, BUCKET.capacity + 1);
    } finally {
      await m.home.cleanup();
    }
  });

  it("a failed lookup is not retried by the next caller until RETRY_MS has passed", async () => {
    const m = await machine(1);
    try {
      const down = counting(() => new Response("", { status: 502 }));
      const ask = (now, fetchImpl = down) =>
        usageFor(m.records[0], { env: m.env, security: m.security, fetchImpl, now });
      await ask(NOW);
      await ask(NOW + 1000);
      await ask(NOW + RETRY_MS - 1);
      assert.equal(down.calls, 1);
      const up = counting();
      const back = await ask(NOW + RETRY_MS, up);
      assert.equal(up.calls, 1);
      assert.equal(back.state, "ok");
    } finally {
      await m.home.cleanup();
    }
  });

  it("an account read by one process is served to every other for POLL_MS without a request", async () => {
    const m = await machine(1);
    try {
      const fetchImpl = counting();
      await usageFor(m.records[0], { env: m.env, security: m.security, fetchImpl, now: NOW });
      const later = await usageFor(m.records[0], {
        env: m.env,
        security: m.security,
        fetchImpl,
        now: NOW + POLL_MS - 1,
      });
      assert.equal(fetchImpl.calls, 1);
      assert.equal(later.state, "ok");
      assert.equal(later.weekly.pct, 61);
    } finally {
      await m.home.cleanup();
    }
  });
});
