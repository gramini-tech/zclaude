// Ranking accounts by room, from synthetic snapshots.
//
// Everything in `src/accounts/rank.js` is a pure function of a snapshot, so the
// decisions Auto and the router make are just return values here.

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { binding, bindingWindows, capacity, eligibility, pick, rank } from "../src/accounts/rank.js";

const NOW = 1_800_000_000_000;
const HOUR = 3_600_000;
const iso = (at) => new Date(at).toISOString();

/** An Anthropic account with everything healthy unless said otherwise. */
function account(name, over = {}) {
  const { fiveHour = 0, weekly = 0, fable = null, resetsAt = iso(NOW + 3 * HOUR), ...rest } = over;
  return {
    name,
    accountUuid: `uuid-${name}`,
    organizationUuid: "org-1",
    provider: "anthropic",
    state: "ok",
    weight: 5,
    windows: {
      fiveHour: { pct: fiveHour, resetsAt: fiveHour === 0 ? null : resetsAt },
      weekly: { pct: weekly, resetsAt: iso(NOW + 4 * 24 * HOUR) },
      scoped: fable === null ? [] : [{ name: "Fable", pct: fable, resetsAt: iso(NOW + 4 * 24 * HOUR) }],
    },
    ...rest,
  };
}

describe("what constrains a class", () => {
  it("binds Fable on its own ceiling as well as the two everybody has", () => {
    const one = account("a", { fable: 100 });
    assert.deepEqual(
      bindingWindows(one, "fable").map((entry) => entry.key),
      ["fiveHour", "weekly", "Fable"],
    );
    assert.deepEqual(
      bindingWindows(one, "opus").map((entry) => entry.key),
      ["fiveHour", "weekly"],
    );
  });

  it("takes the worst window, and trusts a critical severity over its own number", () => {
    assert.equal(binding(account("a", { fiveHour: 10, weekly: 70 }), "opus").window, "weekly");
    const lying = account("b", { fiveHour: 3 });
    lying.windows.fiveHour.severity = "critical";
    assert.equal(binding(lying, "opus").pct, 99, "the provider has already said it is spent");
  });

  it("says when there is nothing to go on", () => {
    assert.equal(binding({ ...account("a"), windows: null }, "opus").unknown, true);
  });
});

describe("eligibility", () => {
  it("never offers a Z.ai profile as an Anthropic account", () => {
    const said = eligibility(account("chinese", { provider: "zai" }), "opus");
    assert.equal(said.ok, false);
    assert.match(said.reason, /Z\.ai/u);
  });

  it("refuses a login that is expired, quarantined or signed out", () => {
    for (const over of [
      { state: "dead" },
      { state: "unauthorized" },
      { refreshExpired: true },
      { quarantined: true },
    ]) {
      assert.equal(eligibility(account("a", over), "opus").ok, false, JSON.stringify(over));
    }
  });

  it("treats a stale reading as the numbers it has, never as an empty account", () => {
    // A fetch fails, the cache keeps serving the last good numbers, and a naive
    // ranking would read a spent account as 0% used and send work to it.
    assert.equal(eligibility(account("old", { state: "stale", weekly: 96 }), "opus").ok, false);
  });

  it("leaves an account alone once its tightest window reaches 95%", () => {
    assert.equal(eligibility(account("a", { weekly: 94 }), "opus").ok, true);
    assert.equal(eligibility(account("a", { weekly: 95 }), "opus").ok, false);
  });
});

describe("comparing accounts of different sizes", () => {
  it("counts what is left in work, not in percent", () => {
    // 5 points left on a Max 20x seat is a whole Pro plan's allowance, and beats
    // the 85 points left on an actual Pro plan.
    assert.equal(capacity(account("big", { weekly: 90, weight: 20 }), "opus"), 1);
    assert.equal(capacity(account("small", { weekly: 10, weight: 1 }), "opus"), 0.85);
  });

  it("counts Fable work as twice as expensive as Opus work", () => {
    const one = account("a", { weekly: 0, fable: 0 });
    assert.equal(capacity(one, "opus"), capacity(one, "fable") * 2);
  });
});

describe("ranking", () => {
  it("puts the account with the most room first and drops the ineligible", () => {
    const order = rank(
      [account("full", { weekly: 99 }), account("half", { weekly: 50 }), account("empty", { weekly: 5 })],
      "opus",
    ).map((entry) => entry.account.name);
    assert.deepEqual(order, ["empty", "half"]);
  });

  it("prefers an unopened 5-hour window, then fewer sessions, on equal room", () => {
    const opened = account("opened", { fiveHour: 0.0001, weekly: 10 });
    opened.windows.fiveHour.pct = 0;
    const closed = account("closed", { weekly: 10 });
    assert.equal(rank([opened, closed], "opus")[0].account.name, "closed");
    const busy = account("busy", { weekly: 10, sessions: 2 });
    const idle = account("idle", { weekly: 10, sessions: 0 });
    assert.equal(rank([busy, idle], "opus")[0].account.name, "idle");
  });

  it("gives identical inputs an identical answer", () => {
    const accounts = [account("a"), account("b"), account("c")];
    const once = rank(accounts, "opus").map((entry) => entry.account.name);
    assert.deepEqual(
      rank(accounts.toReversed(), "opus").map((entry) => entry.account.name),
      once,
    );
  });
});

describe("picking where new work starts", () => {
  it("starts on the emptiest account and says why", () => {
    const chosen = pick([account("busy", { weekly: 80 }), account("free", { weekly: 3 })], "opus", { now: NOW });
    assert.equal(chosen.target, "free");
    assert.match(chosen.reason, /most room/u);
  });

  it("keeps a Fable task on an account with Fable room, never dropping a class", () => {
    const exhausted = account("a", { fable: 100 });
    const roomy = account("b", { weekly: 60, fable: 10 });
    assert.equal(pick([exhausted, roomy], "fable", { now: NOW }).target, "b");
    assert.equal(pick([exhausted, account("c", { weekly: 70 })], "opus", { now: NOW }).target, "a");
  });

  it("names the account that comes back first when every one is spent", () => {
    const later = account("later", { fiveHour: 100, resetsAt: iso(NOW + 4 * HOUR) });
    const sooner = account("sooner", { fiveHour: 100, resetsAt: iso(NOW + HOUR) });
    const chosen = pick([later, sooner], "opus", { now: NOW });
    assert.equal(chosen.target, "sooner");
    assert.match(chosen.reason, /comes back first/u);
  });

  it("answers null rather than throwing when nothing can take the work", () => {
    const chosen = pick([account("dead", { state: "dead" })], "opus", { now: NOW });
    assert.equal(chosen.target, null);
  });
});
