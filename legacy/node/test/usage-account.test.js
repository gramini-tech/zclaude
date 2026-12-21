// Usage is filed by account, never by slot.
//
// The default login's slot (`~/.claude.json` and the unsuffixed Keychain item)
// is the one place zclaude does not own: `claude /login`, the editor, anything
// can put another account in it. If numbers were filed under the name "claude"
// the new account would inherit the old one's quota and its backoff. So every
// entry is filed under accountUuid/organizationUuid as read at the moment of
// asking, and these tests re-sign slots mid-flight to prove it. Nothing here
// touches the network or a Keychain: fetch and `security` are injected.

import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import { claudeCredentialService, DEFAULT_CREDENTIAL_SERVICE } from "../src/profiles/keychain-name.js";
import { defaultLoginRecord, readCache, usageFor, usageForAll, usageKeyOf, usagePath } from "../src/usage/index.js";
import { tempHome } from "./helpers.js";

const NOW = 1_800_000_000_000;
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

const body = (weekly) => ({
  five_hour: { utilization: 10, resets_at: "2026-09-17T18:00:00Z" },
  seven_day: { utilization: weekly, resets_at: "2026-09-21T00:00:00Z" },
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

function fetcher(handler) {
  const calls = [];
  const impl = async (url, init = {}) => {
    calls.push(String(url));
    return handler({ url: String(url), init, calls });
  };
  impl.calls = calls;
  return impl;
}

/** A temp HOME with a default login and any number of profiles, each with a credential. */
async function world(names = ["work", "spare"]) {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude"), USER: "tester" };
  const identityPath = { claude: join(home.dir, ".claude.json") };
  const records = { claude: defaultLoginRecord(env) };
  const blobs = new Map([[DEFAULT_CREDENTIAL_SERVICE, credential()]]);
  for (const name of names) {
    const dir = join(home.dir, "profiles", name);
    await mkdir(dir, { recursive: true });
    identityPath[name] = join(dir, ".claude.json");
    records[name] = { name, provider: "anthropic", dir };
    blobs.set(claudeCredentialService(dir), credential());
  }
  const signIn = (name, accountUuid, organizationUuid) =>
    writeFile(identityPath[name], JSON.stringify({ oauthAccount: { accountUuid, organizationUuid } }), "utf8");
  return { home, env, records, blobs, signIn, security: keychain(blobs) };
}

const KEY_A = "aaaa/orga";
const KEY_B = "bbbb/orgb";

describe("where a record's numbers are filed", () => {
  it("is the account the slot holds, both uuids", async () => {
    const w = await world();
    try {
      await w.signIn("work", "aaaa", "orga");
      assert.equal(await usageKeyOf(w.records.work), KEY_A);
    } finally {
      await w.home.cleanup();
    }
  });

  it("reads the default login's identity from ~/.claude.json beside its directory", async () => {
    const w = await world();
    try {
      assert.equal(await usageKeyOf(w.records.claude), "slot:claude");
      await w.signIn("claude", "aaaa", "orga");
      assert.equal(await usageKeyOf(w.records.claude), KEY_A);
    } finally {
      await w.home.cleanup();
    }
  });

  it("separates one address holding two organisations", async () => {
    const w = await world();
    try {
      await w.signIn("work", "aaaa", "orga");
      await w.signIn("spare", "aaaa", "orgp");
      assert.notEqual(await usageKeyOf(w.records.work), await usageKeyOf(w.records.spare));
    } finally {
      await w.home.cleanup();
    }
  });

  it("files a slot with no account as slot:<name>, and two such slots share nothing", async () => {
    const w = await world();
    try {
      assert.equal(await usageKeyOf(w.records.work), "slot:work");
      assert.equal(await usageKeyOf(w.records.spare), "slot:spare");
      // An identity block missing the organisation is not an account either.
      await writeFile(
        join(w.records.work.dir, ".claude.json"),
        JSON.stringify({ oauthAccount: { accountUuid: "aaaa" } }),
      );
      assert.equal(await usageKeyOf(w.records.work), "slot:work");
    } finally {
      await w.home.cleanup();
    }
  });

  it("files a Z.ai key as zai:<name>, whatever identity file sits there", async () => {
    assert.equal(await usageKeyOf({ name: "glm", provider: "zai", dir: "/nowhere" }), "zai:glm");
  });

  it("answers the usage with the key it was filed under", async () => {
    const w = await world();
    try {
      await w.signIn("work", "aaaa", "orga");
      const usage = await usageFor(w.records.work, {
        env: w.env,
        security: w.security,
        fetchImpl: fetcher(() => Response.json(body(61))),
        now: NOW,
      });
      assert.equal(usage.account, KEY_A);
      assert.deepEqual(Object.keys((await readCache(w.env)).accounts), [KEY_A]);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("two names on one account are one quota", () => {
  it("a profile and the default login on one account make one fetch in a fan-out", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("work", "aaaa", "orga");
      await w.signIn("claude", "aaaa", "orga");
      const fetchImpl = fetcher(() => Response.json(body(61)));
      const results = await usageForAll([w.records.claude, w.records.work], {
        env: w.env,
        security: w.security,
        fetchImpl,
        now: NOW,
      });
      assert.equal(fetchImpl.calls.length, 1, "one lookup answers both names");
      assert.equal(results.claude.weekly.pct, 61);
      assert.equal(results.work.weekly.pct, 61);
      assert.equal(results.claude.account, KEY_A);
      assert.equal(results.work.account, KEY_A);
      assert.deepEqual(Object.keys((await readCache(w.env)).accounts), [KEY_A]);
    } finally {
      await w.home.cleanup();
    }
  });

  it("two profiles on one account make one fetch, and different accounts make two", async () => {
    const w = await world(["one", "two", "three"]);
    try {
      await w.signIn("one", "aaaa", "orga");
      await w.signIn("two", "aaaa", "orga");
      await w.signIn("three", "bbbb", "orgb");
      const fetchImpl = fetcher(() => Response.json(body(20)));
      await usageForAll([w.records.one, w.records.two, w.records.three], {
        env: w.env,
        security: w.security,
        fetchImpl,
        now: NOW,
      });
      assert.equal(fetchImpl.calls.length, 2);
    } finally {
      await w.home.cleanup();
    }
  });

  it("a single lookup for the second name is served from the first's entry", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("work", "aaaa", "orga");
      await w.signIn("claude", "aaaa", "orga");
      const fetchImpl = fetcher(() => Response.json(body(61)));
      const options = { env: w.env, security: w.security, fetchImpl, now: NOW };
      await usageFor(w.records.work, options);
      const other = await usageFor(w.records.claude, { ...options, now: NOW + 1000 });
      assert.equal(fetchImpl.calls.length, 1);
      assert.equal(other.weekly.pct, 61);
    } finally {
      await w.home.cleanup();
    }
  });

  it("one account's 429 backs off both names, because it is one quota", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("work", "aaaa", "orga");
      await w.signIn("claude", "aaaa", "orga");
      const throttle = fetcher(() => new Response("{}", { status: 429, headers: { "retry-after": "300" } }));
      await usageFor(w.records.work, { env: w.env, security: w.security, fetchImpl: throttle, now: NOW, force: true });
      const never = fetcher(() => {
        throw new Error("must not be asked during backoff");
      });
      const served = await usageFor(w.records.claude, {
        env: w.env,
        security: w.security,
        fetchImpl: never,
        now: NOW + 1000,
        force: true,
      });
      assert.equal(never.calls.length, 0);
      assert.equal(served.account, KEY_A);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("a default login re-signed outside zclaude", () => {
  it("serves the new account's own numbers, never the old account's", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("claude", "aaaa", "orga");
      const options = { env: w.env, security: w.security, now: NOW };
      const before = await usageFor(w.records.claude, {
        ...options,
        fetchImpl: fetcher(() => Response.json(body(90))),
      });
      assert.equal(before.weekly.pct, 90);

      await w.signIn("claude", "bbbb", "orgb");
      const fetchImpl = fetcher(() => Response.json(body(5)));
      const after = await usageFor(w.records.claude, { ...options, now: NOW + 1000, fetchImpl });
      assert.equal(fetchImpl.calls.length, 1, "the new account is a cache miss, not a hit on the old entry");
      assert.equal(after.weekly.pct, 5);
      assert.equal(after.account, KEY_B);
    } finally {
      await w.home.cleanup();
    }
  });

  it("does not inherit the old account's backoff either", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("claude", "aaaa", "orga");
      const options = { env: w.env, security: w.security };
      await usageFor(w.records.claude, {
        ...options,
        now: NOW,
        force: true,
        fetchImpl: fetcher(() => new Response("{}", { status: 429, headers: { "retry-after": "300" } })),
      });
      await w.signIn("claude", "bbbb", "orgb");
      const fetchImpl = fetcher(() => Response.json(body(7)));
      const after = await usageFor(w.records.claude, { ...options, now: NOW + 1000, force: true, fetchImpl });
      assert.equal(fetchImpl.calls.length, 1);
      assert.equal(after.weekly.pct, 7);
    } finally {
      await w.home.cleanup();
    }
  });

  it("leaves the old account's entry for a profile that holds that account", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("claude", "aaaa", "orga");
      await w.signIn("work", "aaaa", "orga");
      const options = { env: w.env, security: w.security, now: NOW };
      await usageFor(w.records.claude, { ...options, fetchImpl: fetcher(() => Response.json(body(90))) });

      await w.signIn("claude", "bbbb", "orgb");
      await usageFor(w.records.claude, { ...options, fetchImpl: fetcher(() => Response.json(body(5))) });

      const never = fetcher(() => {
        throw new Error("the profile's account was already read");
      });
      const mine = await usageFor(w.records.work, { ...options, now: NOW + 1000, fetchImpl: never });
      assert.equal(mine.weekly.pct, 90, "the profile still shows its own account's numbers");
      assert.equal(never.calls.length, 0);
      const { accounts } = await readCache(w.env);
      assert.deepEqual(
        Object.keys(accounts).toSorted((a, b) => a.localeCompare(b)),
        [KEY_A, KEY_B],
      );
    } finally {
      await w.home.cleanup();
    }
  });

  it("signing out of the slot files it as slot:claude and shares nothing with the account it left", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("claude", "aaaa", "orga");
      const options = { env: w.env, security: w.security, now: NOW };
      await usageFor(w.records.claude, { ...options, fetchImpl: fetcher(() => Response.json(body(90))) });
      await writeFile(join(w.home.dir, ".claude.json"), "{}", "utf8");
      w.blobs.delete(DEFAULT_CREDENTIAL_SERVICE);
      const out = await usageFor(w.records.claude, {
        ...options,
        now: NOW + 1000,
        fetchImpl: fetcher(() => Response.json(body(1))),
      });
      assert.equal(out.state, "unauthorized");
      assert.equal(out.account, "slot:claude");
      assert.equal((await readCache(w.env)).accounts[KEY_A].weekly.pct, 90);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("an account that changes while its usage is being read", () => {
  it("is not filed, because the numbers may belong to the account that just left", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("claude", "aaaa", "orga");
      const fetchImpl = fetcher(async () => {
        // The sign-in lands while the request is in flight.
        await w.signIn("claude", "bbbb", "orgb");
        return Response.json(body(77));
      });
      const out = await usageFor(w.records.claude, { env: w.env, security: w.security, fetchImpl, now: NOW });
      assert.equal(out.state, "unknown");
      assert.equal(out.fiveHour ?? null, null, "no numbers are shown for either account");
      assert.equal(out.account, KEY_B, "it says where the slot is now");
      const cache = await readCache(w.env).catch(() => ({ accounts: {} }));
      assert.deepEqual(cache.accounts, {}, "nothing was written for either account");
    } finally {
      await w.home.cleanup();
    }
  });

  it("is not filed in a fan-out either", async () => {
    const w = await world(["work"]);
    try {
      await w.signIn("claude", "aaaa", "orga");
      const fetchImpl = fetcher(async () => {
        await w.signIn("claude", "bbbb", "orgb");
        return Response.json(body(77));
      });
      await usageForAll([w.records.claude], { env: w.env, security: w.security, fetchImpl, now: NOW });
      const cache = await readCache(w.env);
      assert.equal(cache.accounts[KEY_A], undefined);
      assert.equal(cache.accounts[KEY_B], undefined);
    } finally {
      await w.home.cleanup();
    }
  });
});

describe("the cache file", () => {
  it("drops a version-1 file, which was filed by profile name, rather than reading it as accounts", async () => {
    const w = await world(["work"]);
    try {
      await mkdir(join(w.home.dir, ".zclaude"), { recursive: true });
      await writeFile(
        usagePath(w.env),
        JSON.stringify({
          version: 1,
          profiles: { claude: { state: "ok", weekly: { pct: 99 }, fetchedAt: NOW } },
          backoffUntil: NOW + 600_000,
        }),
        "utf8",
      );
      const cache = await readCache(w.env);
      assert.deepEqual(cache, { version: 2, accounts: {}, backoffUntil: 0, buckets: {}, claims: {} });
    } finally {
      await w.home.cleanup();
    }
  });

  it("a version-1 entry never serves a lookup, even for a name it was filed under", async () => {
    const w = await world(["work"]);
    try {
      await mkdir(join(w.home.dir, ".zclaude"), { recursive: true });
      await writeFile(
        usagePath(w.env),
        JSON.stringify({ version: 1, profiles: { work: { state: "ok", weekly: { pct: 99 }, fetchedAt: NOW } } }),
        "utf8",
      );
      const fetchImpl = fetcher(() => Response.json(body(4)));
      const out = await usageFor(w.records.work, { env: w.env, security: w.security, fetchImpl, now: NOW + 1000 });
      assert.equal(fetchImpl.calls.length, 1);
      assert.equal(out.weekly.pct, 4);
    } finally {
      await w.home.cleanup();
    }
  });
});
