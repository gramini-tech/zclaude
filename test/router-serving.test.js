// "In use": which Anthropic account each session's requests are on, and which
// alternate answered each class last. Both are read from the ledger and kept
// nowhere else, so the CLI and the editor extension can never disagree with
// what the router actually did.

import assert from "node:assert/strict";
import { appendFile, mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import { DEFAULT_TTL_MS } from "../src/router/affinity.js";
import { appendLedgerEntry, ledgerFilePath, readRecentLedger } from "../src/router/ledger-file.js";
import { readServing, SERVING_WINDOW_MS, servingFrom } from "../src/router/serving.js";
import { tempHome } from "./helpers.js";

const NOW = 1_800_000_000_000;
const MINUTE = 60_000;

/** A ledger row as the handler writes it, with the fields the view reads. */
const row = (at, over = {}) => ({
  at,
  klass: "opus",
  target: "session",
  via: "own login",
  attempts: 1,
  model: "claude-opus-5",
  status: 200,
  ms: 10,
  usage: null,
  error: null,
  ...over,
});

describe("servingFrom", () => {
  const accounts = (view) => view.accounts.map((one) => [one.session, one.account, one.klass, one.at]);
  const models = (view) => view.models.map((one) => [one.klass, one.via, one.model, one.at]);

  it("is the latest answer per session profile and per class, from answered requests inside the window", () => {
    const view = servingFrom(
      [
        row(NOW - 1000, { kind: "session", session: "a", account: "a" }),
        row(NOW - 500, { kind: "anthropic", session: "a", account: "b", via: "b", target: "session" }),
        row(NOW - 400, { kind: "session", session: "b", account: "b", klass: "sonnet" }),
        // A refusal says where a request did not go.
        row(NOW - 350, { kind: "session", session: "c", account: "c", status: 429 }),
        row(NOW - 300, { kind: "session", session: "c", account: "c", status: 503 }),
        row(NOW - 290, { kind: "session", session: "c", account: "c" }),
        row(NOW - 200, { kind: "endpoint", via: "ml", klass: "haiku", model: "qwen3", account: null, session: null }),
        row(NOW - 150, { kind: "zai", via: "glm", klass: "sonnet", model: "glm-5", account: null, session: null }),
        row(NOW - 100, {
          kind: "endpoint",
          via: "spark",
          klass: "haiku",
          model: "qwen-big",
          account: null,
          session: null,
        }),
        row(NOW - 50, { kind: "anthropic", session: null, account: "work", via: "work", target: "any" }),
        // A refusal that is a session's latest request says it is on nothing.
        row(NOW - 10, { kind: "session", session: "d", account: "d", status: 429 }),
        // Nor is an alternate that failed the class's latest request.
        row(NOW - 20, {
          kind: "endpoint",
          via: "ml",
          klass: "opus",
          model: "qwen3",
          account: null,
          session: null,
          status: 502,
        }),
        // Before the window.
        row(NOW - SERVING_WINDOW_MS - 1, { kind: "session", session: "old", account: "old" }),
        row(NOW - SERVING_WINDOW_MS, { kind: "session", session: "edge", account: "edge" }),
      ],
      { now: NOW },
    );
    assert.equal(view.windowMs, SERVING_WINDOW_MS);
    assert.equal(
      SERVING_WINDOW_MS,
      DEFAULT_TTL_MS,
      "as long as a conversation stays bound to the account that answered it",
    );
    assert.deepEqual(accounts(view), [
      // The window's edge itself is inside it; one tick before is not.
      ["edge", "edge", "opus", NOW - SERVING_WINDOW_MS],
      ["a", "b", "opus", NOW - 500],
      ["b", "b", "sonnet", NOW - 400],
      ["c", "c", "opus", NOW - 290],
      [null, "work", "opus", NOW - 50],
    ]);
    assert.deepEqual(models(view), [
      ["haiku", "spark", "qwen-big", NOW - 100],
      ["sonnet", "glm", "glm-5", NOW - 150],
    ]);
  });

  it("follows a session back to its own account once that account answers again", () => {
    const view = servingFrom(
      [
        row(NOW - 900, { kind: "session", session: "a", account: "a" }),
        row(NOW - 800, { kind: "anthropic", session: "a", account: "b", via: "b" }),
        row(NOW - 700, { kind: "session", session: "a", account: "a" }),
      ],
      { now: NOW },
    );
    assert.deepEqual(accounts(view), [["a", "a", "opus", NOW - 700]]);
  });

  it("does not depend on the order the rows arrive in", () => {
    const entries = [
      row(NOW - 100, { kind: "endpoint", via: "spark", klass: "haiku", model: "q2", account: null, session: null }),
      row(NOW - 200, { kind: "endpoint", via: "ml", klass: "haiku", model: "q1", account: null, session: null }),
      row(NOW - 50, { kind: "anthropic", session: "a", account: "b", via: "b" }),
      row(NOW - 500, { kind: "session", session: "a", account: "a" }),
    ];
    const forward = servingFrom(entries, { now: NOW });
    const backward = servingFrom(entries.toReversed(), { now: NOW });
    assert.deepEqual(forward, backward);
    assert.deepEqual(models(forward), [["haiku", "spark", "q2", NOW - 100]]);
    assert.deepEqual(accounts(forward), [["a", "b", "opus", NOW - 50]]);
  });

  it("leaves out a row from before ledger rows said who answered", () => {
    const view = servingFrom(
      [
        row(NOW - 100, { via: "own login" }),
        row(NOW - 95, { via: "work", target: "work", account: "legacy" }),
        row(NOW - 90, { kind: undefined, via: "work", target: "work" }),
        row(NOW - 80, { kind: "endpoint", via: "ml", klass: "haiku", model: null, account: null, session: null }),
      ],
      { now: NOW },
    );
    assert.deepEqual(view.accounts, []);
    assert.deepEqual(models(view), [["haiku", "ml", null, NOW - 80]]);
  });

  it("counts a row with an account as an account whatever its kind, and only a server or Z.ai row as a model", () => {
    const view = servingFrom(
      [
        // Never written today, but the rule is the row's: an account is an account.
        row(NOW - 100, { kind: "endpoint", via: "ml", account: "stray", session: "s" }),
        // An account row with no via is still an account.
        row(NOW - 90, { kind: "session", session: null, account: "work", via: null }),
        // A server or Z.ai row with no via names nothing.
        row(NOW - 80, { kind: "zai", via: null, klass: "sonnet", account: null, session: null }),
        // An Anthropic row with no account is an alternate nowhere.
        row(NOW - 70, { kind: "anthropic", via: "x", account: null, session: null, klass: "haiku" }),
        // A session with no profile header: nobody's account, and not a model.
        row(NOW - 60, { kind: "session", session: null, account: null }),
      ],
      { now: NOW },
    );
    assert.deepEqual(accounts(view), [
      ["s", "stray", "opus", NOW - 100],
      [null, "work", "opus", NOW - 90],
    ]);
    assert.deepEqual(models(view), []);
  });

  it("keeps two sessions apart when one names a profile and the other does not, on the same account", () => {
    const view = servingFrom(
      [
        row(NOW - 100, { kind: "session", session: null, account: "work" }),
        row(NOW - 90, { kind: "anthropic", session: "work", account: "spare", via: "spare" }),
        row(NOW - 80, { kind: "session", session: "other", account: "work" }),
      ],
      { now: NOW },
    );
    assert.deepEqual(accounts(view), [
      [null, "work", "opus", NOW - 100],
      ["work", "spare", "opus", NOW - 90],
      ["other", "work", "opus", NOW - 80],
    ]);
  });

  it("takes its window and its now from the caller, and is empty for nothing", () => {
    assert.deepEqual(servingFrom([], { now: NOW }), { windowMs: SERVING_WINDOW_MS, accounts: [], models: [] });
    assert.deepEqual(servingFrom([null, undefined, {}, "junk"], { now: NOW }).accounts, []);
    const short = servingFrom([row(NOW - 10 * MINUTE, { kind: "session", session: "a", account: "a" })], {
      now: NOW,
      windowMs: 5 * MINUTE,
    });
    assert.equal(short.windowMs, 5 * MINUTE);
    assert.deepEqual(short.accounts, []);
    assert.deepEqual(
      servingFrom([row(NOW - 10 * MINUTE, { kind: "session", session: "a", account: "a" })], { now: NOW }).accounts,
      [],
      "the default window is five minutes",
    );
    assert.deepEqual(
      servingFrom([row(NOW - 4 * MINUTE, { kind: "session", session: "a", account: "a" })], { now: NOW }).accounts,
      [{ session: "a", account: "a", klass: "opus", at: NOW - 4 * MINUTE }],
    );
  });

  it("never hands back more of a row than the view needs", () => {
    const view = servingFrom(
      [
        row(NOW - 100, { kind: "session", session: "a", account: "a", model: "claude-opus-5", usage: { input: 9 } }),
        row(NOW - 90, { kind: "endpoint", via: "ml", klass: "haiku", model: "qwen3", account: null, session: null }),
      ],
      { now: NOW },
    );
    const alphabetical = (a, b) => a.localeCompare(b);
    assert.deepEqual(Object.keys(view.accounts[0]).toSorted(alphabetical), ["account", "at", "klass", "session"]);
    assert.deepEqual(Object.keys(view.models[0]).toSorted(alphabetical), ["at", "klass", "model", "via"]);
  });
});

describe("the recent ledger, for the view", () => {
  async function machine() {
    const home = await tempHome();
    const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
    return { home, env, path: ledgerFilePath(env) };
  }
  const entry = (n) => ({ at: n, klass: "sonnet", target: "vllm", via: "vllm", kind: "endpoint", status: 200, ms: n });

  it("is empty when nothing was ever written", async () => {
    const { home, env } = await machine();
    try {
      assert.deepEqual(await readRecentLedger({ env, since: 0 }), []);
    } finally {
      await home.cleanup();
    }
  });

  it("gives the rows from `since` on, oldest first", async () => {
    const { home, env } = await machine();
    try {
      for (const n of [5, 3, 4, 1, 2]) await appendLedgerEntry(entry(n), { env });
      assert.deepEqual(
        (await readRecentLedger({ env, since: 0 })).map((one) => one.at),
        [1, 2, 3, 4, 5],
        "not newest first, which is readLedgerFile's order: a view built in time order needs the oldest first",
      );
      assert.deepEqual(
        (await readRecentLedger({ env, since: 3 })).map((one) => one.at),
        [3, 4, 5],
      );
      assert.deepEqual(await readRecentLedger({ env, since: 6 }), []);
    } finally {
      await home.cleanup();
    }
  });

  it("skips a torn line and keeps the rest", async () => {
    const { home, env, path } = await machine();
    try {
      await appendLedgerEntry(entry(1), { env });
      await appendFile(path, '{"at":2,"klass":"son\n', { mode: 0o600 });
      await appendLedgerEntry(entry(3), { env });
      assert.deepEqual(
        (await readRecentLedger({ env, since: 0 })).map((one) => one.at),
        [1, 3],
      );
    } finally {
      await home.cleanup();
    }
  });

  it("reads only the last 256 KB, dropping the line that is cut at the start", async () => {
    const { home, env, path } = await machine();
    try {
      await mkdir(join(path, ".."), { recursive: true });
      const big = JSON.stringify({ ...entry(1), note: "x".repeat(300 * 1024) });
      await writeFile(path, `${big}\n${JSON.stringify(entry(2))}\n${JSON.stringify(entry(3))}\n`);
      assert.deepEqual(
        (await readRecentLedger({ env, since: 0 })).map((one) => one.at),
        [2, 3],
        "the first line's start is outside the tail, so its cut remainder is not a row",
      );
    } finally {
      await home.cleanup();
    }
  });

  it("reaches into the rotated file when the current one is shorter than the tail", async () => {
    const { home, env, path } = await machine();
    try {
      await mkdir(join(path, ".."), { recursive: true });
      await writeFile(`${path}.1`, `${JSON.stringify(entry(1))}\n${JSON.stringify(entry(2))}\n`);
      await writeFile(path, `${JSON.stringify(entry(3))}\n`);
      assert.deepEqual(
        (await readRecentLedger({ env, since: 0 })).map((one) => one.at),
        [1, 2, 3],
        "oldest first, across the rotation",
      );
      // The rotated file's own tail is cut the same way.
      await writeFile(
        `${path}.1`,
        `${JSON.stringify({ ...entry(0), note: "y".repeat(300 * 1024) })}\n${JSON.stringify(entry(1))}\n`,
      );
      assert.deepEqual(
        (await readRecentLedger({ env, since: 0 })).map((one) => one.at),
        [1, 3],
      );
      // A long current file still gives its own rows whole, oldest first.
      await writeFile(
        path,
        `${JSON.stringify({ ...entry(9), note: "z".repeat(300 * 1024) })}\n${JSON.stringify(entry(10))}\n`,
      );
      const late = await readRecentLedger({ env, since: 3 });
      assert.deepEqual(
        late.map((one) => one.at),
        [10],
        "and `since` still drops what is older than the view asks for",
      );
      assert.ok(
        late.every((one) => one.at !== 0),
        "a line cut at the start of a tail is never half a row",
      );
    } finally {
      await home.cleanup();
    }
  });

  it("never throws for a file it cannot read", async () => {
    const { home, env, path } = await machine();
    try {
      await mkdir(path, { recursive: true });
      assert.deepEqual(await readRecentLedger({ env, since: 0 }), []);
    } finally {
      await home.cleanup();
    }
  });
});

describe("readServing", () => {
  it("is the view over what the ledger on disk holds, within the window", async () => {
    const home = await tempHome();
    const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
    try {
      const now = Date.now();
      for (const entry of [
        row(now - 4 * MINUTE, { kind: "session", session: "a", account: "a" }),
        row(now - 3 * MINUTE, { kind: "anthropic", session: "a", account: "b", via: "b", target: "session" }),
        row(now - 2 * MINUTE, {
          kind: "endpoint",
          via: "ml",
          klass: "haiku",
          model: "qwen3",
          account: null,
          session: null,
        }),
        // Older than the window.
        row(now - 20 * MINUTE, { kind: "session", session: "gone", account: "gone" }),
        { at: 1, klass: "sonnet", target: "x", via: "x", status: 200 },
      ])
        await appendLedgerEntry(entry, { env });

      const view = await readServing({ env, now });
      assert.equal(view.windowMs, SERVING_WINDOW_MS);
      assert.deepEqual(
        view.accounts.map((one) => [one.session, one.account]),
        [["a", "b"]],
      );
      assert.deepEqual(
        view.models.map((one) => [one.klass, one.via, one.model]),
        [["haiku", "ml", "qwen3"]],
      );

      // A narrower window sees less; a later now sees nothing.
      const narrow = await readServing({ env, now, windowMs: 2.5 * MINUTE });
      assert.deepEqual(narrow.accounts, []);
      assert.equal(narrow.windowMs, 2.5 * MINUTE);
      assert.deepEqual((await readServing({ env, now: now + SERVING_WINDOW_MS + MINUTE })).models, []);
    } finally {
      await home.cleanup();
    }
  });

  it("is empty on a machine that has never routed", async () => {
    const home = await tempHome();
    const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude") };
    try {
      assert.deepEqual(await readServing({ env }), { windowMs: SERVING_WINDOW_MS, accounts: [], models: [] });
    } finally {
      await home.cleanup();
    }
  });
});
