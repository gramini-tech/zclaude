/* eslint-disable unicorn/prefer-https -- the fake LAN endpoints are plain http, as vLLM is */
// Which account answers, and which are sitting out.

import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import { putRegistered } from "../src/profiles/registry.js";
import { createSelector, ENDPOINT_HEALTH_MS, SNAPSHOT_MS } from "../src/router/select.js";
import { tempHome } from "./helpers.js";

const NOW = 1_800_000_000_000;

/** An inventory account, in the shape `rank` expects. */
const account = (name, { fiveHour = 10, weekly = 10, weight = 5, state = "ok" } = {}) => ({
  name,
  provider: "anthropic",
  registered: true,
  accountUuid: `uuid-${name}`,
  organizationUuid: "org-1",
  weight,
  tier: "default_claude_max_5x",
  refreshExpired: false,
  quarantined: false,
  state,
  sessions: 0,
  windows: { fiveHour: { pct: fiveHour, resetsAt: null }, weekly: { pct: weekly, resetsAt: null }, scoped: [] },
});

async function machine(names) {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude"), USER: "tester" };
  for (const name of names) {
    const dir = join(home.dir, ".zclaude", "profiles", name, "home");
    await mkdir(dir, { recursive: true });
    await putRegistered({ name, provider: "anthropic", dir }, env);
  }
  return { home, env };
}

/** An inventory that answers with whatever the test wants, and never reads a Keychain. */
const inventoryOf = (accounts) => async () => ({ accounts, active: null, slot: {}, sessions: new Map() });

describe("how often the account snapshot is taken", () => {
  it("refreshes on its own clock rather than per request", async () => {
    // inventory() reads the registry, every Keychain item, the renewal state
    // and the usage cache. Doing that per request would be several `security`
    // subprocesses before a single byte moved.
    const { home, env } = await machine([]);
    try {
      assert.equal(SNAPSHOT_MS, 30_000);
      let taken = 0;
      const selector = createSelector({
        env,
        inventoryImpl: async () => {
          taken += 1;
          return { accounts: [] };
        },
      });
      await selector.refresh({ now: NOW });
      await selector.refresh({ now: NOW + SNAPSHOT_MS - 1 });
      assert.equal(taken, 1, "inside the interval the last snapshot stands");
      await selector.refresh({ now: NOW + SNAPSHOT_MS + 1 });
      assert.equal(taken, 2);
      await selector.refresh({ now: NOW + SNAPSHOT_MS + 2, force: true });
      assert.equal(taken, 3, "and a forced refresh is what a quota 429 triggers");
    } finally {
      await home.cleanup();
    }
  });

  it("takes one snapshot for concurrent refreshes", async () => {
    const { home, env } = await machine([]);
    try {
      let taken = 0;
      const selector = createSelector({
        env,
        inventoryImpl: async () => {
          taken += 1;
          await new Promise((resolve) => {
            setTimeout(resolve, 5);
          });
          return { accounts: [] };
        },
      });
      await Promise.all(Array.from({ length: 5 }, () => selector.refresh({ now: NOW, force: true })));
      assert.equal(taken, 1);
    } finally {
      await home.cleanup();
    }
  });
});

describe("choosing where a request goes", () => {
  it("takes the first target in the chain that can serve it", async () => {
    const { home, env } = await machine(["work", "spare"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const chosen = await selector.choose({
        candidates: [
          { name: "work", kind: "anthropic", profile: "work" },
          { name: "spare", kind: "anthropic", profile: "spare" },
        ],
        klass: "opus",
        now: NOW,
      });
      assert.equal(chosen.target.profile, "work");
      assert.equal(chosen.rest.length, 1, "and the rest is the order to fall back through");
      assert.equal(chosen.rest[0].profile, "spare");
    } finally {
      await home.cleanup();
    }
  });

  it("skips a target naming a profile that no longer exists", async () => {
    const { home, env } = await machine(["spare"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const chosen = await selector.choose({
        candidates: [
          { name: "gone", kind: "anthropic", profile: "removed" },
          { name: "spare", kind: "anthropic", profile: "spare" },
        ],
        klass: "opus",
        now: NOW,
      });
      assert.equal(chosen.target.profile, "spare", "the rest of the chain still works");
    } finally {
      await home.cleanup();
    }
  });

  it("serves a Z.ai target without needing any account snapshot", async () => {
    const { home, env } = await machine([]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const chosen = await selector.choose({
        candidates: [{ name: "glm", kind: "zai", model: "latest" }],
        klass: "sonnet",
        now: NOW,
      });
      assert.equal(chosen.target.kind, "zai");
      assert.equal(chosen.target.record, null, "a key is not a profile");
    } finally {
      await home.cleanup();
    }
  });

  it("says the chain is exhausted rather than inventing somewhere to go", async () => {
    const { home, env } = await machine([]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const chosen = await selector.choose({
        candidates: [{ name: "gone", kind: "anthropic", profile: "removed" }],
        klass: "opus",
        now: NOW,
      });
      assert.equal(chosen.target, null);
      assert.match(chosen.reason, /nothing in this class's chain/u);
    } finally {
      await home.cleanup();
    }
  });

  it("skips an account the caller has already tried", async () => {
    const { home, env } = await machine(["work", "spare"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const chosen = await selector.choose({
        candidates: [
          { name: "work", kind: "anthropic", profile: "work" },
          { name: "spare", kind: "anthropic", profile: "spare" },
        ],
        klass: "opus",
        now: NOW,
        excluded: new Set(["work"]),
      });
      assert.equal(chosen.target.profile, "spare");
    } finally {
      await home.cleanup();
    }
  });
});

describe("accounts sitting out", () => {
  it("skips a penalised account until its window is back", async () => {
    const { home, env } = await machine(["work", "spare"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const candidates = [
        { name: "work", kind: "anthropic", profile: "work" },
        { name: "spare", kind: "anthropic", profile: "spare" },
      ];
      selector.penalise("work", { untilMs: 1_800_000, why: "quota exhausted", now: NOW });

      const during = await selector.choose({ candidates, klass: "opus", now: NOW + 1000 });
      assert.equal(during.target.profile, "spare");

      // A penalty is a time-boxed skip in memory, never a change to the
      // registry: an account that hit its window at noon is fine again at five.
      const after = await selector.choose({ candidates, klass: "opus", now: NOW + 1_800_001 });
      assert.equal(after.target.profile, "work");
    } finally {
      await home.cleanup();
    }
  });

  it("reports what is sitting out and why, and forgets it once it is over", async () => {
    const { home, env } = await machine(["work"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      selector.penalise("work", { untilMs: 60_000, why: "quota exhausted", now: NOW });
      const held = selector.sittingOut(NOW + 1000);
      assert.equal(held.length, 1);
      assert.equal(held[0].name, "work");
      assert.equal(held[0].why, "quota exhausted");
      assert.deepEqual(selector.sittingOut(NOW + 61_000), []);
    } finally {
      await home.cleanup();
    }
  });

  it("ignores a penalty with no name", async () => {
    const { home, env } = await machine([]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      selector.penalise(null, { untilMs: 1000, why: "nothing", now: NOW });
      assert.deepEqual(selector.sittingOut(NOW), []);
    } finally {
      await home.cleanup();
    }
  });
});

describe("keeping a conversation where its cache is", () => {
  it("moves the preferred account to the front without overriding the chain", async () => {
    const { home, env } = await machine(["work", "spare"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const candidates = [
        { name: "work", kind: "anthropic", profile: "work" },
        { name: "spare", kind: "anthropic", profile: "spare" },
      ];
      const chosen = await selector.choose({ candidates, klass: "opus", now: NOW, prefer: "spare" });
      assert.equal(chosen.target.profile, "spare");
      assert.match(chosen.reason, /already holds this conversation/u);
      assert.equal(chosen.rest[0].profile, "work", "the rest of the chain is intact behind it");
    } finally {
      await home.cleanup();
    }
  });

  it("never resurrects an account that is sitting out", async () => {
    const { home, env } = await machine(["work", "spare"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      selector.penalise("spare", { untilMs: 60_000, why: "quota exhausted", now: NOW });
      const chosen = await selector.choose({
        candidates: [
          { name: "work", kind: "anthropic", profile: "work" },
          { name: "spare", kind: "anthropic", profile: "spare" },
        ],
        klass: "opus",
        now: NOW,
        prefer: "spare",
      });
      assert.equal(chosen.target.profile, "work", "affinity is advisory, and a spent account is not a candidate");
    } finally {
      await home.cleanup();
    }
  });

  it("ignores a preference for an account that is not in the chain", async () => {
    const { home, env } = await machine(["work"]);
    try {
      const selector = createSelector({ env, intervalMs: 60_000 });
      const chosen = await selector.choose({
        candidates: [{ name: "work", kind: "anthropic", profile: "work" }],
        klass: "opus",
        now: NOW,
        prefer: "somewhere-else",
      });
      assert.equal(chosen.target.profile, "work");
      assert.match(chosen.reason, /first in the chain/u);
    } finally {
      await home.cleanup();
    }
  });
});

describe("ranking for an auto target", () => {
  it("orders by capacity, so the emptiest plan answers first", async () => {
    const { home, env } = await machine(["small", "big"]);
    try {
      // 3% of a 20x seat is far more room than 55% of a 5x one, which is what
      // capacity measures and a raw percentage would get backwards.
      const selector = createSelector({
        env,
        intervalMs: 60_000,
        inventoryImpl: inventoryOf([
          account("small", { fiveHour: 55, weight: 5 }),
          account("big", { fiveHour: 3, weight: 20 }),
        ]),
      });
      await selector.refresh({ now: NOW, force: true });
      const chosen = await selector.choose({
        candidates: [{ name: "any", kind: "anthropic", profile: "auto" }],
        klass: "opus",
        now: NOW,
      });
      assert.equal(chosen.target.profile, "big", "the larger plan with room, not the emptier percentage");
      assert.equal(chosen.rest[0].profile, "small", "and the other is still behind it");
    } finally {
      await home.cleanup();
    }
  });

  it("does not offer a Z.ai target that has already refused this request", async () => {
    // Found live: `expand` honoured `excluded` for Anthropic profiles but not
    // for Z.ai ones, so a chain whose first target was Z.ai kept returning that
    // same target. A class whose Z.ai key is missing exhausted against one
    // target instead of falling through to the account behind it.
    const { home, env } = await machine(["work"]);
    try {
      const selector = createSelector({ env, intervalMs: 0, inventoryImpl: async () => ({ accounts: [] }) });
      await selector.refresh({ now: NOW, force: true });
      const candidates = [
        { name: "glm", kind: "zai", model: "latest" },
        { name: "work", kind: "anthropic", profile: "work" },
      ];
      const first = await selector.choose({ candidates, klass: "sonnet", now: NOW });
      assert.equal(first.target.name, "glm");
      const next = await selector.choose({ candidates, klass: "sonnet", now: NOW, excluded: new Set(["glm"]) });
      assert.equal(next.target.name, "work", "the chain must move past a target that already refused");
      const nothing = await selector.choose({
        candidates,
        klass: "sonnet",
        now: NOW,
        excluded: new Set(["glm", "work"]),
      });
      assert.equal(nothing.target, null);
    } finally {
      await home.cleanup();
    }
  });

  it("keeps serving from the last snapshot when a refresh fails", async () => {
    // A snapshot that cannot be taken is not a reason to refuse traffic, and a
    // pinned target does not need one at all.
    const { home, env } = await machine(["work"]);
    try {
      const selector = createSelector({
        env,
        intervalMs: 0,
        inventoryImpl: async () => {
          throw new Error("the keychain would not answer");
        },
      });
      const taken = await selector.refresh({ now: NOW, force: true });
      assert.ok(Array.isArray(taken.accounts), "a failed inventory still answers with a shape");
      const chosen = await selector.choose({
        candidates: [{ name: "work", kind: "anthropic", profile: "work" }],
        klass: "opus",
        now: NOW,
      });
      assert.equal(chosen.target.profile, "work");
    } finally {
      await home.cleanup();
    }
  });
});

describe("sticky mode: when a session keeps its own login and when it moves off its account", () => {
  const SESSION = [{ name: "session", kind: "session" }];
  /** An inventory account with any field overridden. */
  const shaped = (name, over = {}) => ({ ...account(name), ...over });
  const scoped = (pct, name) => ({
    fiveHour: { pct: 10, resetsAt: null },
    weekly: { pct: 10, resetsAt: null },
    scoped: [{ name, pct }],
  });
  /** A machine with every account registered, so a moved target finds its record. */
  const standing = async (accounts) => {
    const { home, env } = await machine(accounts.map((one) => one.name));
    const selector = createSelector({ env, intervalMs: 0, inventoryImpl: inventoryOf(accounts) });
    await selector.refresh({ now: NOW, force: true });
    return {
      selector,
      /** The session's slot for a session that started on `sessionProfile` (none named when left out). */
      own: (sessionProfile, { klass = "opus", anthropic = "sticky", now = NOW } = {}) =>
        selector.choose({
          candidates: SESSION,
          klass,
          now,
          request: sessionProfile === undefined ? { klass } : { klass, sessionProfile },
          anthropic,
        }),
      cleanup: () => home.cleanup(),
    };
  };
  const others = [account("spare", { fiveHour: 40 }), account("roomy", { fiveHour: 2 })];

  it("keeps its own login while its account has room, at 94% too", async () => {
    for (const fiveHour of [1, 50, 94]) {
      const w = await standing([account("full", { fiveHour }), ...others]);
      try {
        const chosen = await w.own("full");
        assert.equal(chosen.target.kind, "session", `${fiveHour}%`);
        assert.equal(chosen.target.record, null, "no other login is read");
        assert.deepEqual(chosen.rest, []);
      } finally {
        await w.cleanup();
      }
    }
  });

  it("keeps its own login when it names no profile, or one this machine has no numbers for", async () => {
    // `full` is at 99%: a session known to be on it would move, so each of
    // these is a session the router cannot place on any account.
    const w = await standing([account("full", { fiveHour: 99 }), ...others]);
    try {
      for (const sessionProfile of [undefined, null, "", "a-zai-key", "never-registered"]) {
        const chosen = await w.own(sessionProfile);
        assert.equal(chosen.target.kind, "session", String(sessionProfile));
        assert.deepEqual(chosen.rest, []);
      }
    } finally {
      await w.cleanup();
    }
  });

  it("moves to the account with most room, carrying that account's record, once its own is full or unusable", async () => {
    const unusable = [
      ["at 96% of the five-hour window", () => account("full", { fiveHour: 96 })],
      ["at 96% of a window scoped to the class", () => shaped("full", { windows: scoped(96, "opus") })],
      ["at 97% of the week", () => account("full", { weekly: 97 })],
      ["dead", () => shaped("full", { state: "dead" })],
      ["signed out", () => shaped("full", { state: "unauthorized" })],
      ["quarantined", () => shaped("full", { quarantined: true })],
      ["refresh expired", () => shaped("full", { refreshExpired: true })],
    ];
    for (const [why, own] of unusable) {
      const w = await standing([own(), ...others]);
      try {
        const chosen = await w.own("full");
        assert.equal(chosen.target.kind, "anthropic", why);
        assert.equal(chosen.target.profile, "roomy", `${why}: the roomiest, not the first`);
        assert.equal(chosen.target.record?.name, "roomy", `${why}: its login is what will be sent`);
        assert.equal(chosen.rest[0]?.profile, "spare", `${why}: the rest of the chain stands behind it`);
        assert.equal(chosen.rest.length, 1, `${why}: and its own account is not behind it`);
      } finally {
        await w.cleanup();
      }
    }
  });

  it("leaves the decision to the class: a window scoped to another class does not move an account", async () => {
    const w = await standing([shaped("full", { windows: scoped(99, "sonnet") }), ...others]);
    try {
      assert.equal((await w.own("full")).target.kind, "session", "opus work is not bound by a sonnet window");
      assert.equal((await w.own("full", { klass: "sonnet" })).target.profile, "roomy", "sonnet work is");
    } finally {
      await w.cleanup();
    }
  });

  it("moves a Fable session to where Fable has room, not to the emptiest account", async () => {
    // roomy is the emptiest by its 5-hour window but its own Fable window is spent; spare has Fable room.
    const w = await standing([
      shaped("full", { windows: scoped(97, "Fable") }),
      shaped("roomy", { windows: { ...scoped(99, "Fable"), fiveHour: { pct: 1, resetsAt: null } } }),
      shaped("spare", { windows: { ...scoped(20, "Fable"), fiveHour: { pct: 40, resetsAt: null } } }),
    ]);
    try {
      const chosen = await w.own("full", { klass: "fable" });
      assert.equal(chosen.target.profile, "spare");
      assert.deepEqual(
        chosen.rest.map((one) => one.profile),
        [],
        "no account whose Fable window is spent is behind it",
      );
      assert.equal((await w.own("full", { klass: "opus" })).target.kind, "session", "opus work stays put");
    } finally {
      await w.cleanup();
    }
  });

  it("a model's own limit benches the account for that class only, until that window resets", async () => {
    const resetsAt = new Date(NOW + 3 * 3_600_000).toISOString();
    const w = await standing([
      shaped("full", { windows: { ...scoped(40, "Fable"), scoped: [{ name: "Fable", pct: 40, resetsAt }] } }),
      account("roomy", { fiveHour: 30 }),
    ]);
    try {
      w.selector.penalise("full", { untilMs: null, why: "this model's own limit is spent", now: NOW, klass: "fable" });
      assert.equal((await w.own("full", { klass: "fable" })).target.profile, "roomy", "fable moves");
      assert.equal((await w.own("full", { klass: "opus" })).target.kind, "session", "opus keeps its own login");
      assert.equal(
        (await w.own("roomy", { klass: "fable" })).target.kind,
        "session",
        "another account's fable work is untouched",
      );
      const [held] = w.selector.sittingOut(NOW + 1000);
      assert.deepEqual([held.name, held.klass], ["full", "fable"]);
      assert.equal(held.until, Date.parse(resetsAt), "until the Fable window's own reset, from the snapshot");
      assert.equal((await w.own("full", { klass: "fable", now: Date.parse(resetsAt) + 1 })).target.kind, "session");
    } finally {
      await w.cleanup();
    }
  });

  it("moves off an account that is sitting out, whatever its numbers say, and back once it is over", async () => {
    const w = await standing([account("full", { fiveHour: 2 }), account("roomy", { fiveHour: 60 })]);
    try {
      assert.equal((await w.own("full")).target.kind, "session");
      w.selector.penalise("full", { untilMs: 60_000, why: "quota exhausted", now: NOW });
      assert.equal((await w.own("full")).target.profile, "roomy", "the only account with room, though it has less");
      assert.equal(
        (await w.own("roomy")).target.kind,
        "session",
        "another session, on the account that is fine, is untouched",
      );
      assert.equal(
        (await w.own("full", { now: NOW + 61_000 })).target.kind,
        "session",
        "its window back, so is its login",
      );
    } finally {
      await w.cleanup();
    }
  });

  it("says nothing can take it, rather than sending a full account its request", async () => {
    const w = await standing([account("full", { fiveHour: 96 }), account("roomy", { fiveHour: 97 })]);
    try {
      const chosen = await w.own("full");
      assert.equal(chosen.target, null);
      assert.match(chosen.reason, /nothing in this class's chain/u);
    } finally {
      await w.cleanup();
    }
  });

  it("is sticky's rule only: balanced moves every session by room, whatever it named", async () => {
    const w = await standing([account("full", { fiveHour: 1 }), account("roomy", { fiveHour: 60 })]);
    try {
      const chosen = await w.own("full", { anthropic: "balanced" });
      assert.equal(chosen.target.kind, "anthropic");
      assert.equal(chosen.target.profile, "full", "it has the most room, as for any other session");
      assert.equal(chosen.rest[0].profile, "roomy");
    } finally {
      await w.cleanup();
    }
  });
});

describe("local servers and alternates", () => {
  const A = "http://a.test:8000";
  const B = "http://b.test:8000";
  const C = "http://c.test:8000";
  /** A local model server profile, as `account add --provider vllm` records it. */
  const register = (env, home, name, spec) =>
    putRegistered(
      {
        name,
        provider: "vllm",
        url: A,
        equivalent: "sonnet",
        model: { id: "m", contextWindow: 8000, tools: false },
        ...spec,
      },
      env,
    );
  /** A fetch that says which servers are up, and records what it was asked. */
  const upFetch = (down = []) => {
    const wrapper = async (url) => {
      wrapper.calls.push(String(url));
      const unreachable = down.some((one) => String(url).startsWith(one));
      return { ok: !unreachable };
    };
    wrapper.calls = [];
    return wrapper;
  };
  /** A selector over no accounts, with the named servers registered and all of them up. */
  const over = async (env, home, servers = [], { fetchImpl = upFetch(), inventoryImpl = inventoryOf([]) } = {}) => {
    for (const [name, spec] of servers) await register(env, home, name, spec);
    const selector = createSelector({ env, intervalMs: 0, fetchImpl, inventoryImpl });
    await selector.refresh({ now: NOW, force: true });
    return { selector, fetchImpl };
  };
  const probes = (fetchImpl) => fetchImpl.calls;
  const alternates = [{ name: "alt", kind: "alternates" }];
  /** Every place the class could go, best first. */
  const order = async (selector, klass, extra = {}) => {
    const { target, rest } = await selector.choose({
      candidates: alternates,
      klass,
      now: NOW,
      request: { klass },
      ...extra,
    });
    return target ? [target, ...rest] : [];
  };

  it("refuses an endpoint for the reason it cannot take the request", async () => {
    const { endpointRefusal } = await import("../src/router/select.js");
    const e = { kind: "endpoint", contextWindow: 8000, tools: false, classes: ["sonnet", "haiku"] };
    assert.equal(endpointRefusal(e, null), null);
    assert.match(endpointRefusal(e, { klass: "opus" }), /not for this class/u);
    assert.match(endpointRefusal(e, { klass: "sonnet", needsTools: true }), /tools/u);
    assert.match(endpointRefusal(e, { klass: "sonnet", promptTokens: () => 7000, maxTokens: 1500 }), /8000-token/u);
    assert.equal(
      endpointRefusal(e, { klass: "sonnet", promptTokens: () => 7000, maxTokens: 1000 }),
      null,
      "exactly full fits",
    );
    assert.equal(endpointRefusal(e, { klass: "sonnet" }), null, "a request that says nothing about size fits");
    assert.equal(
      endpointRefusal(e, { klass: "sonnet", promptTokens: () => "many" }),
      null,
      "nor one that cannot count",
    );
    assert.equal(endpointRefusal({ ...e, contextWindow: null }, { klass: "sonnet", promptTokens: () => 1e9 }), null);
    assert.equal(endpointRefusal({ ...e, tools: true }, { klass: "haiku", needsTools: true }), null);
  });

  it("expands alternates to the registered servers that answer the class, closest first, then each Z.ai profile's GLM", async () => {
    const { home, env } = await machine([]);
    try {
      for (const name of ["z1", "z2"]) {
        await putRegistered({ name, provider: "zai", dir: join(home.dir, name) }, env);
      }
      const { selector, fetchImpl } = await over(env, home, [
        ["sonnetbox", { model: { id: "m", contextWindow: 8000, tools: false } }],
        ["haikubox", { url: B, equivalent: "haiku", model: { id: "h", contextWindow: 8000, tools: false } }],
      ]);
      const sonnet = await order(selector, "sonnet");
      assert.deepEqual(
        sonnet.map((one) => one.name),
        ["sonnetbox", "glm.z1", "glm.z2"],
        "a haiku-equivalent server is not offered sonnet work",
      );
      assert.equal(sonnet[0].kind, "endpoint");
      assert.equal(sonnet[0].model, "m", "the server's own model");
      assert.equal(sonnet[0].url, A);
      assert.equal(sonnet[0].record, null, "a server has no login");
      assert.equal(sonnet[2].model, "latest");
      assert.equal(sonnet[2].name, `glm.${sonnet[2].zaiProfile}`);
      assert.ok(!probes(fetchImpl).includes(`${B}/v1/models`), "and is not asked whether it is up");

      const haiku = await order(selector, "haiku");
      assert.deepEqual(
        haiku.map((one) => one.name),
        ["haikubox", "sonnetbox", "glm.z1", "glm.z2"],
        "the closest class goes first, whatever order they were registered in",
      );
      assert.equal(haiku[0].model, "h");
      assert.equal(haiku.at(-1).model, "latest:fast", "haiku takes the fast GLM");
    } finally {
      await home.cleanup();
    }
  });

  it("carries what the profile recorded onto the target, with the class that was asked for", async () => {
    const { home, env } = await machine([]);
    try {
      const { selector } = await over(env, home, [
        ["box", { model: { id: "qwen3-32b", contextWindow: 65_536, tools: true } }],
      ]);
      assert.equal(selector.snapshot().local[0]?.name, "box");
      const [sonnet] = await order(selector, "sonnet");
      assert.deepEqual(
        {
          kind: sonnet.kind,
          model: sonnet.model,
          url: sonnet.url,
          contextWindow: sonnet.contextWindow,
          tools: sonnet.tools,
        },
        { kind: "endpoint", model: "qwen3-32b", url: A, contextWindow: 65_536, tools: true },
      );
      assert.deepEqual(sonnet.classes, ["sonnet"]);
      const [haiku] = await order(selector, "haiku");
      assert.deepEqual(haiku.classes, ["haiku"], "one gate reads the class it was offered for");
    } finally {
      await home.cleanup();
    }
  });

  it("offers a server to the class it stands in for and every class below it, never above", async () => {
    const { home, env } = await machine([]);
    try {
      const { selector } = await over(env, home, [
        ["son", {}],
        ["opus", { url: B, equivalent: "opus" }],
        ["fab", { url: C, equivalent: "fable" }],
      ]);
      const offer = async (klass) => (await order(selector, klass)).map((one) => one.name);
      assert.deepEqual(await offer("haiku"), ["son", "opus", "fab"]);
      assert.deepEqual(await offer("sonnet"), ["son", "opus", "fab"]);
      assert.deepEqual(await offer("opus"), ["opus", "fab"]);
      assert.deepEqual(await offer("fable"), ["fab"]);
      assert.deepEqual(await offer("unknown"), [], "a model nobody can class goes nowhere near a server");
    } finally {
      await home.cleanup();
    }
  });

  it("leaves out a server that is excluded, sitting out or unfit, and lets the fittest and GLM stand", async () => {
    const { home, env } = await machine([]);
    try {
      await putRegistered({ name: "z1", provider: "zai", dir: join(home.dir, "z1") }, env);
      const { selector } = await over(env, home, [
        ["a", {}],
        ["b", { url: B }],
        ["big", { url: C, equivalent: "fable", tools: true, model: { id: "big", contextWindow: 1e6, tools: true } }],
      ]);
      const names = async (extra) => (await order(selector, "sonnet", extra)).map((one) => one.name);
      assert.deepEqual(await names({}), ["a", "b", "big", "glm.z1"]);
      // With the session behind the alternates, the whole chain survives each cut below.
      const chain = [
        { name: "alt", kind: "alternates" },
        { name: "session", kind: "session" },
      ];
      const whole = await selector.choose({
        candidates: chain,
        klass: "sonnet",
        now: NOW,
        request: { klass: "sonnet" },
      });
      assert.deepEqual(
        [whole.target, ...whole.rest].map((one) => one.name),
        ["a", "b", "big", "glm.z1", "session"],
      );
      assert.deepEqual(await names({ excluded: new Set(["a"]) }), ["b", "big", "glm.z1"]);
      selector.penalise("b", { untilMs: 60_000, why: "down", now: NOW });
      assert.deepEqual(await names({ excluded: new Set(["a"]) }), ["big", "glm.z1"]);
      assert.deepEqual(await names({ request: { klass: "sonnet", needsTools: true } }), ["big", "glm.z1"]);
      assert.deepEqual(
        await names({ request: { klass: "sonnet", promptTokens: () => 9000, maxTokens: 1 } }),
        ["big", "glm.z1"],
        "past a and b's context",
      );
    } finally {
      await home.cleanup();
    }
  });

  it("reads servers from the registry and the snapshot, never from the table: a `targets` argument is ignored", async () => {
    const { home, env } = await machine([]);
    try {
      const { selector, fetchImpl } = await over(env, home, [["a", {}]]);
      const legacy = await selector.choose({
        candidates: alternates,
        klass: "sonnet",
        now: NOW,
        targets: { old: { kind: "endpoint", url: "http://old.test:8000", model: "old", classes: ["sonnet"] } },
        request: { klass: "sonnet" },
      });
      assert.deepEqual(
        [legacy.target, ...legacy.rest].map((one) => one.name),
        ["a"],
        "the table's endpoint is not one",
      );
      assert.ok(probes(fetchImpl).every((url) => !url.includes("old.test")));
      assert.deepEqual(
        selector.snapshot().local.map((one) => one.name),
        ["a"],
      );
    } finally {
      await home.cleanup();
    }
  });

  it("checks a server's health once per window, and again after it", async () => {
    const { home, env } = await machine([]);
    try {
      const { selector, fetchImpl } = await over(env, home, [["a", {}]]);
      await order(selector, "sonnet");
      await order(selector, "sonnet", { now: NOW + 29_000 });
      assert.deepEqual(probes(fetchImpl), [`${A}/v1/models`], "once inside the window");
      await order(selector, "sonnet", { now: NOW + ENDPOINT_HEALTH_MS + 1 });
      assert.equal(probes(fetchImpl).length, 2);
    } finally {
      await home.cleanup();
    }
  });

  it("shares one health check between concurrent requests", async () => {
    const { home, env } = await machine([]);
    try {
      const { selector, fetchImpl } = await over(env, home, [["a", {}]]);
      const results = await Promise.all([
        order(selector, "sonnet"),
        order(selector, "sonnet"),
        order(selector, "haiku"),
      ]);
      assert.equal(probes(fetchImpl).length, 1);
      assert.ok(results.every((one) => one[0]?.name === "a"));
    } finally {
      await home.cleanup();
    }
  });

  it("treats a failing, throwing or hanging health check as down, with a timeout bound on the probe", async () => {
    const { home, env } = await machine([]);
    try {
      let signal;
      const hangs = (_url, init) => {
        ({ signal } = init);
        return new Promise((_resolve, reject) => {
          init.signal.addEventListener("abort", () => reject(new Error("timed out")));
        });
      };
      const throws = async () => {
        throw new Error("no route to host");
      };
      // The hanging one is cut off by the probe's own timeout, in real time.
      for (const fetchImpl of [upFetch([A]), throws, hangs]) {
        const { selector } = await over(env, home, [["a", {}]], { fetchImpl });
        assert.deepEqual(await order(selector, "sonnet"), [], "nothing is offered");
      }
      assert.ok(signal instanceof AbortSignal, "the probe carries its own timeout");
      // The same registration with a server that answers is offered, so the empties above are the fetch's doing.
      const { selector } = await over(env, home, [["a", {}]]);
      assert.equal((await order(selector, "sonnet"))[0].name, "a");
    } finally {
      await home.cleanup();
    }
  });

  it("is up again after the window when the server comes back", async () => {
    const { home, env } = await machine([]);
    try {
      let up = false;
      const fetchImpl = async () => ({ ok: up });
      const { selector } = await over(env, home, [["a", {}]], { fetchImpl });
      assert.deepEqual(await order(selector, "sonnet"), []);
      up = true;
      assert.deepEqual(await order(selector, "sonnet"), [], "still the cached answer");
      const later = NOW + ENDPOINT_HEALTH_MS + 1;
      assert.deepEqual(
        await order(selector, "sonnet", { now: later }),
        [],
        "a stale answer is served while the probe renews it, so no request waits on a probe",
      );
      await new Promise((resolve) => {
        setImmediate(resolve);
      });
      assert.equal((await order(selector, "sonnet", { now: later }))[0].name, "a");
    } finally {
      await home.cleanup();
    }
  });

  it("moves a bound server to the front of the alternates", async () => {
    const { home, env } = await machine([]);
    try {
      const { selector } = await over(env, home, [
        ["a", {}],
        ["b", { url: B }],
      ]);
      const chosen = await selector.choose({
        candidates: alternates,
        klass: "sonnet",
        now: NOW,
        request: { klass: "sonnet" },
        prefer: "b",
      });
      assert.equal(chosen.target.name, "b");
      assert.match(chosen.reason, /holds this conversation's cache/u);
    } finally {
      await home.cleanup();
    }
  });

  it("finds a server registered after the last snapshot only once a new one is taken", async () => {
    const { home, env } = await machine([]);
    try {
      const { selector } = await over(env, home, []);
      assert.deepEqual(selector.snapshot().local, []);
      await register(env, home, "late", {});
      assert.deepEqual(await order(selector, "sonnet"), [], "the snapshot is read, never the registry on a request");
      await selector.refresh({ now: NOW, force: true });
      assert.equal((await order(selector, "sonnet"))[0].name, "late");
    } finally {
      await home.cleanup();
    }
  });

  it("turns the session slot into the roomiest account in balanced mode, and leaves it alone in sticky", async () => {
    const { home, env } = await machine(["full", "roomy"]);
    try {
      const selector = createSelector({
        env,
        intervalMs: 0,
        inventoryImpl: inventoryOf([account("full", { fiveHour: 80 }), account("roomy", { fiveHour: 5 })]),
      });
      await selector.refresh({ now: NOW, force: true });
      const candidates = [{ name: "session", kind: "session" }];
      const sticky = await selector.choose({ candidates, klass: "opus", now: NOW });
      assert.equal(sticky.target.kind, "session");
      assert.equal(sticky.rest.length, 0);
      const balanced = await selector.choose({ candidates, klass: "opus", now: NOW, anthropic: "balanced" });
      assert.equal(balanced.target.profile, "roomy");
      assert.equal(balanced.target.kind, "anthropic");
      assert.equal(balanced.rest[0].profile, "full");
      const without = await selector.choose({
        candidates,
        klass: "opus",
        now: NOW,
        anthropic: "balanced",
        excluded: new Set(["roomy"]),
      });
      assert.equal(without.target.profile, "full");
    } finally {
      await home.cleanup();
    }
  });

  it("offers the session once unless it is excluded or sitting out", async () => {
    const { home, env } = await machine([]);
    try {
      const selector = createSelector({ env, intervalMs: 0, inventoryImpl: inventoryOf([]) });
      const candidates = [{ name: "session", kind: "session" }];
      assert.equal((await selector.choose({ candidates, klass: "opus", now: NOW })).target.name, "session");
      assert.equal(
        (await selector.choose({ candidates, klass: "opus", now: NOW, excluded: new Set(["session"]) })).target,
        null,
      );
    } finally {
      await home.cleanup();
    }
  });
});
