// The shadow of a profile's own login: kept while the login is its account,
// put back over another account's (a /login inside a session), never written
// from or back as another account. File store throughout (Linux), so nothing
// reaches a real Keychain.

import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";

import { forgetShadow, keepShadow, restoreShadow } from "../src/profiles/shadow.js";
import { isolatedEnv, tempHome } from "./helpers.js";

const LINUX = { platform: /** @type {NodeJS.Platform} */ ("linux") };
const ACME = { accountUuid: "u-1", organizationUuid: "o-acme", email: "me@x.y", organization: "Acme" };
const block = (org, uuid = "u-1") => ({
  accountUuid: uuid,
  organizationUuid: `o-${org.toLowerCase()}`,
  emailAddress: "me@x.y",
  organizationName: org,
});

describe("the shadow of a profile's own login", () => {
  let home;
  let env;
  let record;
  /** Put a login in the profile, as Claude Code leaves it: the credentials file and the identity block. */
  const holds = async (token, identity) => {
    await writeFile(join(record.dir, ".credentials.json"), JSON.stringify({ claudeAiOauth: { refreshToken: token } }));
    await writeFile(join(record.dir, ".claude.json"), JSON.stringify({ oauthAccount: identity }));
  };
  const held = async () => ({
    token: JSON.parse(await readFile(join(record.dir, ".credentials.json"), "utf8")).claudeAiOauth.refreshToken,
    org: JSON.parse(await readFile(join(record.dir, ".claude.json"), "utf8")).oauthAccount.organizationName,
  });

  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
    record = { name: "work", provider: "anthropic", dir: join(home.dir, "work"), account: ACME };
    await mkdir(record.dir, { recursive: true });
  });
  afterEach(() => home.cleanup());

  it("is kept while the login is the profile's account, and again only when that login changes", async () => {
    await holds("rt-1", block("Acme"));
    assert.equal(await keepShadow(record, { env, ...LINUX }), "saved");
    assert.equal(await keepShadow(record, { env, ...LINUX }), "current");
    await holds("rt-2", block("Acme"));
    assert.equal(await keepShadow(record, { env, ...LINUX }), "saved", "a rotated token is kept too");
  });

  it("is never written from another account's login, nor for a profile bound to none", async () => {
    await holds("rt-other", block("Other"));
    assert.equal(await keepShadow(record, { env, ...LINUX }), "skipped");
    await holds("rt-1", block("Acme"));
    assert.equal(await keepShadow({ ...record, account: null }, { env, ...LINUX }), "skipped");
    assert.deepEqual(await restoreShadow(record, { env, ...LINUX }), {
      restored: false,
      why: "no copy of its own login was kept",
    });
  });

  it("puts the profile's own login back over a /login as another account", async () => {
    await holds("rt-1", block("Acme"));
    await keepShadow(record, { env, ...LINUX });
    await holds("rt-other", block("Other"));
    assert.equal(await keepShadow(record, { env, ...LINUX }), "skipped", "the other account is not kept");
    assert.deepEqual(await restoreShadow(record, { env, ...LINUX }), { restored: true, why: null });
    assert.deepEqual(await held(), { token: "rt-1", org: "Acme" });
  });

  it("refuses to put back a copy that is not the profile's account", async () => {
    await holds("rt-1", block("Acme"));
    await keepShadow(record, { env, ...LINUX });
    const moved = { ...record, account: { ...ACME, organizationUuid: "o-new" } };
    assert.deepEqual(await restoreShadow(moved, { env, ...LINUX }), {
      restored: false,
      why: "the copy kept is not its account's",
    });
  });

  it("is gone once forgotten, so a signed-out profile has nothing put back", async () => {
    await holds("rt-1", block("Acme"));
    await keepShadow(record, { env, ...LINUX });
    await forgetShadow(record, { env, ...LINUX });
    assert.equal((await restoreShadow(record, { env, ...LINUX })).restored, false);
  });
});
