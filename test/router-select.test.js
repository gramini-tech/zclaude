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

describe("endpoints and alternates", () => {
  const ep = (url, over = {}) => ({
    name: url.includes("a.") ? "a" : "b",
    kind: "endpoint",
    url,
    model: "m",
    contextWindow: 8000,
    tools: false,
    classes: ["sonnet", "haiku"],
    ...over,
  });
  const A = "http://a.test:8000";
  const B = "http://b.test:8000";
  const upFetch = (down = []) => {
    const wrapper = async (url) => {
      wrapper.calls.push(String(url));
      const unreachable = down.some((one) => String(url).startsWith(one));
      return { ok: !unreachable };
    };
    wrapper.calls = [];
    return wrapper;
  };
  const probes = (fetchImpl) => fetchImpl.calls;

  it("refuses an endpoint for the reason it cannot take the request", async () => {
    const { endpointRefusal } = await import("../src/router/select.js");
    const e = ep(A);
    assert.equal(endpointRefusal(e, null), null);
    assert.match(endpointRefusal(e, { klass: "opus" }), /not for this class/u);
    assert.match(endpointRefusal(e, { klass: "sonnet", needsTools: true }), /tools/u);
    assert.match(
      endpointRefusal(e, { klass: "sonnet", estimatedTokens: 7000, maxTokens: 1500 }),
      /8000-token context/u,
    );
    assert.equal(
      endpointRefusal(e, { klass: "sonnet", estimatedTokens: 7000, maxTokens: 1000 }),
      null,
      "exactly full fits",
    );
    assert.equal(endpointRefusal({ ...e, contextWindow: null }, { klass: "sonnet", estimatedTokens: 1e9 }), null);
    assert.equal(endpointRefusal({ ...e, tools: true }, { klass: "haiku", needsTools: true }), null);
  });

  it("expands alternates to endpoints in table order, then each Z.ai profile's GLM", async () => {
    const { home, env } = await machine([]);
    try {
      for (const name of ["z1", "z2"]) {
        await putRegistered({ name, provider: "zai", dir: join(home.dir, name) }, env);
      }
      const selector = createSelector({ env, intervalMs: 0, fetchImpl: upFetch(), inventoryImpl: inventoryOf([]) });
      await selector.refresh({ now: NOW, force: true });
      const targets = { b: ep(B), alt: { kind: "alternates" }, a: ep(A) };
      const sonnet = await selector.choose({
        candidates: [{ name: "alt", kind: "alternates" }],
        klass: "sonnet",
        now: NOW,
        targets,
        request: { klass: "sonnet" },
      });
      const order = [sonnet.target, ...sonnet.rest].map((one) => one.name);
      assert.deepEqual(order.slice(0, 2), ["b", "a"]);
      assert.deepEqual(
        order.slice(2).toSorted((a, b) => a.localeCompare(b)),
        ["glm.z1", "glm.z2"],
      );
      assert.equal(sonnet.target.model, "m", "the endpoint's own model");
      assert.equal(sonnet.rest[2].model, "latest");
      assert.equal(sonnet.rest[2].name, `glm.${sonnet.rest[2].zaiProfile}`);

      const haiku = await selector.choose({
        candidates: [{ name: "alt", kind: "alternates" }],
        klass: "haiku",
        now: NOW,
        targets,
        request: { klass: "haiku" },
      });
      assert.equal(haiku.rest.at(-1).model, "latest:fast", "haiku takes the fast GLM");
    } finally {
      await home.cleanup();
    }
  });

  it("leaves out an endpoint that is excluded, sitting out or unfit, and lets GLM and the session stand", async () => {
    const { home, env } = await machine([]);
    try {
      await putRegistered({ name: "z1", provider: "zai", dir: join(home.dir, "z1") }, env);
      const selector = createSelector({ env, intervalMs: 0, fetchImpl: upFetch(), inventoryImpl: inventoryOf([]) });
      await selector.refresh({ now: NOW, force: true });
      const targets = { a: ep(A), b: ep(B) };
      const candidates = [
        { name: "alt", kind: "alternates" },
        { name: "session", kind: "session" },
      ];
      const names = async (extra) =>
        [
          ...[
            await selector.choose({
              candidates,
              klass: "sonnet",
              now: NOW,
              targets,
              request: { klass: "sonnet" },
              ...extra,
            }),
          ].flatMap((one) => [one.target, ...one.rest]),
        ].map((one) => one.name);
      assert.deepEqual(await names({}), ["a", "b", "glm.z1", "session"]);
      assert.deepEqual(await names({ excluded: new Set(["a"]) }), ["b", "glm.z1", "session"]);
      selector.penalise("b", { untilMs: 60_000, why: "down", now: NOW });
      assert.deepEqual(await names({ excluded: new Set(["a"]) }), ["glm.z1", "session"]);
      assert.deepEqual(await names({ request: { klass: "sonnet", needsTools: true } }), ["glm.z1", "session"]);
      assert.deepEqual(await names({ request: { klass: "opus" } }), ["glm.z1", "session"], "class gate");
    } finally {
      await home.cleanup();
    }
  });

  it("checks an endpoint's health once per window, and again after it", async () => {
    const { home, env } = await machine([]);
    try {
      const fetchImpl = upFetch();
      const selector = createSelector({ env, intervalMs: 0, fetchImpl, inventoryImpl: inventoryOf([]) });
      const input = {
        candidates: [{ name: "a", ...ep(A) }],
        klass: "sonnet",
        request: { klass: "sonnet" },
      };
      await selector.choose({ ...input, now: NOW });
      await selector.choose({ ...input, now: NOW + 29_000 });
      assert.deepEqual(probes(fetchImpl), [`${A}/v1/models`], "once inside the window");
      await selector.choose({ ...input, now: NOW + ENDPOINT_HEALTH_MS + 1 });
      assert.equal(probes(fetchImpl).length, 2);
    } finally {
      await home.cleanup();
    }
  });

  it("shares one health check between concurrent requests", async () => {
    const { home, env } = await machine([]);
    try {
      const fetchImpl = upFetch();
      const selector = createSelector({ env, intervalMs: 0, fetchImpl, inventoryImpl: inventoryOf([]) });
      const input = { candidates: [{ name: "a", ...ep(A) }], klass: "sonnet", request: { klass: "sonnet" }, now: NOW };
      const results = await Promise.all([selector.choose(input), selector.choose(input), selector.choose(input)]);
      assert.equal(probes(fetchImpl).length, 1);
      assert.ok(results.every((one) => one.target?.name === "a"));
    } finally {
      await home.cleanup();
    }
  });

  it("treats a failing or throwing or hanging health check as down, with a timeout bound on the probe", async () => {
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
        const selector = createSelector({ env, intervalMs: 0, fetchImpl, inventoryImpl: inventoryOf([]) });
        const chosen = await selector.choose({
          candidates: [{ name: "a", ...ep(A) }],
          klass: "sonnet",
          request: { klass: "sonnet" },
          now: NOW,
        });
        assert.equal(chosen.target, null);
      }
      assert.ok(signal instanceof AbortSignal, "the probe carries its own timeout");
    } finally {
      await home.cleanup();
    }
  });

  it("is up again after the window when the server comes back", async () => {
    const { home, env } = await machine([]);
    try {
      let up = false;
      const fetchImpl = async () => ({ ok: up });
      const selector = createSelector({ env, intervalMs: 0, fetchImpl, inventoryImpl: inventoryOf([]) });
      const input = { candidates: [{ name: "a", ...ep(A) }], klass: "sonnet", request: { klass: "sonnet" } };
      assert.equal((await selector.choose({ ...input, now: NOW })).target, null);
      up = true;
      assert.equal((await selector.choose({ ...input, now: NOW + 1000 })).target, null, "still the cached answer");
      assert.equal((await selector.choose({ ...input, now: NOW + ENDPOINT_HEALTH_MS + 1 })).target.name, "a");
    } finally {
      await home.cleanup();
    }
  });

  it("moves a bound endpoint to the front of the alternates", async () => {
    const { home, env } = await machine([]);
    try {
      const selector = createSelector({ env, intervalMs: 0, fetchImpl: upFetch(), inventoryImpl: inventoryOf([]) });
      await selector.refresh({ now: NOW, force: true });
      const chosen = await selector.choose({
        candidates: [{ name: "alt", kind: "alternates" }],
        klass: "sonnet",
        now: NOW,
        targets: { a: ep(A), b: ep(B) },
        request: { klass: "sonnet" },
        prefer: "b",
      });
      assert.equal(chosen.target.name, "b");
      assert.match(chosen.reason, /holds this conversation's cache/u);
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
