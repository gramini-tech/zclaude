// The account inventory counts running sessions and reads usage by account.
//
// A profile's "sessions" is the load on the account it holds now, not on the
// name a session was launched under: two profiles on one account show the same
// load, and a session started on an account the profile has since left does
// not count. Usage is the same: read from the account's entry.

import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, it } from "node:test";

import { inventory } from "../src/accounts/inventory.js";
import { putRegistered } from "../src/profiles/registry.js";
import { startToken } from "../src/sessions/liveness.js";
import { recordSession } from "../src/sessions/store.js";
import { usagePath } from "../src/usage/index.js";
import { tempHome } from "./helpers.js";

const NOW = Date.now();
const security = async () => ({ code: 44, stdout: "", stderr: "" });
const fetchImpl = async () => {
  throw new Error("the cache is fresh; nothing should be asked");
};

async function machine(accountsByName) {
  const home = await tempHome();
  const env = { HOME: home.dir, ZCLAUDE_HOME: join(home.dir, ".zclaude"), USER: "tester" };
  for (const [name, ids] of Object.entries(accountsByName)) {
    const dir = join(home.dir, ".zclaude", "profiles", name, "home");
    await mkdir(dir, { recursive: true });
    await putRegistered({ name, provider: "anthropic", dir }, env);
    if (ids) {
      await writeFile(
        join(dir, ".claude.json"),
        JSON.stringify({ oauthAccount: { accountUuid: ids[0], organizationUuid: ids[1] } }),
      );
    }
  }
  return { home, env };
}

async function session(env, profile, accountKey) {
  await recordSession(
    {
      profile,
      account: null,
      pid: process.pid,
      startToken: await startToken(process.pid),
      configDir: "/x",
      cwd: "/repo",
      ...(accountKey && { accountKey }),
    },
    { env, now: NOW },
  );
}

const byName = (result) => Object.fromEntries(result.accounts.map((one) => [one.name, one]));

describe("the inventory's sessions", () => {
  it("counts by the account a profile holds, so two profiles on one account show one load", async () => {
    const { home, env } = await machine({ work: ["aaaa", "orga"], twin: ["aaaa", "orga"], other: ["bbbb", "orgb"] });
    try {
      await session(env, "claude", "aaaa/orga");
      const result = await inventory({ env, security, fetchImpl, now: NOW });
      const accounts = byName(result);
      assert.equal(accounts.work.sessions, 1, "a session on the default login's account is this account's load");
      assert.equal(accounts.twin.sessions, 1);
      assert.equal(accounts.other.sessions, 0);
    } finally {
      await home.cleanup();
    }
  });

  it("does not count a session started under a profile's name on an account it no longer holds", async () => {
    const { home, env } = await machine({ work: ["bbbb", "orgb"] });
    try {
      await session(env, "work", "aaaa/orga");
      assert.equal(byName(await inventory({ env, security, fetchImpl, now: NOW })).work.sessions, 0);
    } finally {
      await home.cleanup();
    }
  });

  it("counts nothing for a signed-out profile or a session recorded without an account", async () => {
    const { home, env } = await machine({ fresh: null, work: ["aaaa", "orga"] });
    try {
      await session(env, "fresh");
      await session(env, "work");
      const accounts = byName(await inventory({ env, security, fetchImpl, now: NOW }));
      assert.equal(accounts.fresh.sessions, 0);
      assert.equal(accounts.work.sessions, 0);
    } finally {
      await home.cleanup();
    }
  });

  it("reads each profile's windows from its account's entry in the cache", async () => {
    const { home, env } = await machine({ work: ["aaaa", "orga"], other: ["bbbb", "orgb"] });
    try {
      const entry = (pct) => ({
        state: "ok",
        fiveHour: { pct, resetsAt: null },
        weekly: { pct, resetsAt: null },
        fetchedAt: NOW,
      });
      await writeFile(
        usagePath(env),
        JSON.stringify({ version: 2, accounts: { "aaaa/orga": entry(70), "bbbb/orgb": entry(5) }, backoffUntil: 0 }),
      );
      const accounts = byName(await inventory({ env, security, fetchImpl, now: NOW }));
      assert.equal(accounts.work.windows.fiveHour.pct, 70);
      assert.equal(accounts.other.windows.fiveHour.pct, 5);
    } finally {
      await home.cleanup();
    }
  });
});
