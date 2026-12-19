// Signing another machine's Claude accounts in from this one (sync/remote-login.js,
// `zclaude sync login`). The OAuth round trip runs against a real localhost
// listener with Anthropic faked; the vault is the in-memory Drive the sync
// tests share; no Keychain is reached (ZCLAUDE_NO_KEYCHAIN, file stores).

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, writeFile, mkdir } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, it } from "node:test";

import { cmdSyncGroup } from "../src/sync-commands.js";
import { createDeviceKey } from "../src/sync/crypto.js";
import { updateSyncState } from "../src/sync/engine.js";
import { putRegistered } from "../src/profiles/registry.js";
import {
  AUTHORIZE_URL,
  LOGIN_TTL_MS,
  SCOPES,
  WrongAccount,
  checkOwner,
  loginName,
  mintLogin,
  openLogin,
  receiveLogins,
  sealLogin,
  sendLogin,
} from "../src/sync/remote-login.js";
import { writeProfileLogin } from "../src/sync/tokens.js";
import { captureOutput, isolatedEnv, tempHome } from "./helpers.js";
import { fakeDrive } from "./sync-fixtures.js";

const LINUX = "linux";
const ACCOUNT = { accountUuid: "acct-1", organizationUuid: "org-1", email: "me@x.y", organization: "Acme" };

/** Anthropic's two endpoints, answering as for `owner`, and recording what they were sent. */
function anthropic({ owner = ACCOUNT, tokenStatus = 200 } = {}) {
  const sent = [];
  const fetchImpl = async (url, init) => {
    sent.push({ url: String(url), body: init?.body ? JSON.parse(init.body) : null, headers: init?.headers });
    if (String(url).includes("/oauth/token")) {
      const body = { access_token: "at-new", refresh_token: "rt-new", expires_in: 28_800, scope: SCOPES.join(" ") };
      return Response.json(body, { status: tokenStatus });
    }
    const profile = {
      account: { uuid: owner.accountUuid, email: owner.email, has_claude_max: true },
      organization: {
        uuid: owner.organizationUuid,
        name: owner.organization,
        rate_limit_tier: "default_claude_max_20x",
      },
    };
    return Response.json(profile, { status: 200 });
  };
  return { sent, fetchImpl };
}

/** Play the browser: once the authorize page is opened, come back to the redirect with `params`. */
const browser = (params) => async (url) => {
  const asked = new URL(url);
  const back = new URL(asked.searchParams.get("redirect_uri"));
  const query = new URLSearchParams(typeof params === "function" ? params(asked) : params);
  if (!query.has("state")) query.set("state", asked.searchParams.get("state"));
  back.search = query.toString();
  // Not awaited by mintLogin's caller: the page load runs while it waits for the code.
  fetch(back).catch(() => {});
};

describe("minting a login in this browser", () => {
  it("asks Claude's authorize page as Claude Code does, exchanges the code with its PKCE verifier, and says whose it is", async () => {
    const fake = anthropic();
    let opened = "";
    const minted = await mintLogin({
      hint: "me@x.y",
      openUrl: (url) => {
        opened = url;
        return browser({ code: "the-code" })(url);
      },
      fetchImpl: fake.fetchImpl,
      now: () => 1000,
    });
    const asked = new URL(opened);
    assert.equal(`${asked.origin}${asked.pathname}`, AUTHORIZE_URL);
    assert.equal(asked.searchParams.get("client_id"), "9d1c250a-e61b-44d9-88ed-5944d1962f5e");
    assert.equal(asked.searchParams.get("code_challenge_method"), "S256");
    assert.equal(asked.searchParams.get("scope"), SCOPES.join(" "));
    assert.equal(asked.searchParams.get("login_hint"), "me@x.y");
    assert.match(asked.searchParams.get("redirect_uri"), /^http:\/\/localhost:\d+\/callback$/u);

    const exchange = fake.sent.find((one) => one.url.includes("/oauth/token")).body;
    assert.equal(exchange.grant_type, "authorization_code");
    assert.equal(exchange.code, "the-code");
    assert.equal(exchange.redirect_uri, asked.searchParams.get("redirect_uri"));
    const challenge = createHash("sha256").update(exchange.code_verifier).digest("base64url");
    assert.equal(challenge, asked.searchParams.get("code_challenge"), "the verifier answers the challenge");

    assert.deepEqual(minted.owner, ACCOUNT);
    assert.deepEqual(minted.blob.claudeAiOauth, {
      accessToken: "at-new",
      refreshToken: "rt-new",
      expiresAt: 1000 + 28_800_000,
      scopes: [...SCOPES],
      subscriptionType: "max",
      rateLimitTier: "default_claude_max_20x",
    });
  });

  it("ignores a return that does not carry its state, and fails on a refused consent", async () => {
    const fake = anthropic();
    await assert.rejects(
      mintLogin({
        openUrl: async (url) => {
          // A forged return first (wrong state, answered 400), then the real refusal.
          await browser({ code: "x", state: "forged" })(url);
          await browser({ error: "access_denied" })(url);
        },
        fetchImpl: fake.fetchImpl,
      }),
      /not completed \(access_denied\)/u,
    );
    assert.equal(fake.sent.length, 0, "nothing was exchanged");
  });

  it("gives up when the browser does not come back", async () => {
    await assert.rejects(mintLogin({ timeoutMs: 50, fetchImpl: anthropic().fetchImpl }), /did not come back in time/u);
  });

  it("fails plainly when Claude will not exchange the code", async () => {
    const fake = anthropic({ tokenStatus: 400 });
    await assert.rejects(
      mintLogin({ openUrl: browser({ code: "c" }), fetchImpl: fake.fetchImpl }),
      /would not exchange the sign-in for a login \(HTTP 400\)/u,
    );
  });
});

describe("whose login it is", () => {
  const record = { name: "work", account: ACCOUNT };

  it("accepts the profile's own account and organisation", () => {
    checkOwner(ACCOUNT, record);
  });

  it("refuses the same address in another organisation, naming both", () => {
    const other = { ...ACCOUNT, organizationUuid: "org-personal", organization: "personal" };
    assert.throws(
      () => checkOwner(other, record),
      (error) =>
        error instanceof WrongAccount &&
        /me@x\.y · personal/u.test(error.message) &&
        /work's \(me@x\.y · Acme\)/u.test(error.message),
    );
  });

  it("lets an unbound profile take any account", () => {
    checkOwner({ ...ACCOUNT, accountUuid: "else" }, { name: "new", account: null });
  });
});

describe("sealing a login to one machine", () => {
  const blob = { claudeAiOauth: { accessToken: "a", refreshToken: "r", expiresAt: 5 } };

  it("opens on that machine only, and only under its own name", () => {
    const mini = createDeviceKey();
    const air = createDeviceKey();
    const sealed = sealLogin({
      blob,
      machine: "m-mini",
      publicKey: mini.publicKey,
      profile: "work",
      from: "m-here",
      now: 0,
    });
    const body = JSON.parse(sealed.text);
    assert.equal(sealed.name, loginName("m-mini", "work"));
    assert.equal(body.expiresAt, LOGIN_TTL_MS);
    assert.doesNotMatch(sealed.text, /"r"|refreshToken/u, "nothing of the login is in the clear");
    assert.deepEqual(openLogin(sealed.name, body, mini), blob);
    assert.throws(() => openLogin(sealed.name, body, air));
    assert.throws(() => openLogin(loginName("m-mini", "home"), body, mini), "a renamed file does not open");
  });
});

describe("receiving logins in a sync round", () => {
  let home;
  let env;
  let drive;
  const device = createDeviceKey();
  const blob = { claudeAiOauth: { accessToken: "a2", refreshToken: "r2", expiresAt: 9e15 } };
  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
    drive = fakeDrive();
  });
  afterEach(() => home.cleanup());

  const record = (name) => ({ name, dir: join(home.dir, name), provider: "anthropic" });
  const send = (machine, profile, { now = 0, key = device.publicKey, replace = false } = {}) =>
    sendLogin(drive, sealLogin({ blob, machine, publicKey: key, profile, from: "m-here", replace, now }));
  const receive = (profiles, now = 1000) =>
    receiveLogins(drive, {
      files: [...drive.files.values()].map(({ id, name }) => ({ id, name })),
      machine: "m-me",
      device,
      now,
      getRecord: async (name) => (profiles.includes(name) ? record(name) : null),
      install: (one, login, { replace }) => writeProfileLogin(one, login, { env, platform: LINUX, replace, now }),
    });
  const names = () => [...drive.files.values()].map((file) => file.name).toSorted((a, b) => a.localeCompare(b));
  /** The login the profile holds now, from its credentials file. */
  const held = async (name) => JSON.parse(await readFile(join(home.dir, name, ".credentials.json"), "utf8"));

  it("installs a login for this machine as the profile's own and takes it out of the vault", async () => {
    await send("m-me", "work");
    const got = await receive(["work"]);
    assert.deepEqual(got.installed, ["work"]);
    assert.deepEqual(await held("work"), blob);
    assert.deepEqual(names(), []);
  });

  it("leaves another machine's login alone, and waits for a profile that has not arrived yet", async () => {
    // Sealed to a key this machine holds and for a profile it has: only the machine id keeps it out.
    await send("m-other", "work");
    await send("m-me", "later");
    const got = await receive(["work"]);
    assert.deepEqual(got.installed, []);
    assert.deepEqual(names(), [loginName("m-me", "later"), loginName("m-other", "work")]);
  });

  it("deletes one that waited past its day, whoever it was for", async () => {
    await send("m-other", "work", { now: 0 });
    await receive(["work"], LOGIN_TTL_MS + 1);
    assert.deepEqual(names(), []);
  });

  it("keeps a working login the profile already has, unless asked to replace it", async () => {
    const own = { claudeAiOauth: { accessToken: "mine", refreshToken: "mine-r", expiresAt: 9e15 } };
    await mkdir(join(home.dir, "work"), { recursive: true });
    await writeFile(join(home.dir, "work", ".credentials.json"), JSON.stringify(own));
    await send("m-me", "work");
    assert.deepEqual((await receive(["work"])).kept, ["work"]);
    assert.deepEqual(await held("work"), own);
    await send("m-me", "work", { replace: true });
    assert.deepEqual((await receive(["work"])).installed, ["work"]);
    assert.deepEqual(await held("work"), blob);
  });

  it("drops one sealed to another device key and says why", async () => {
    await send("m-me", "work", { key: createDeviceKey().publicKey });
    const got = await receive(["work"]);
    assert.equal(got.failed[0].profile, "work");
    assert.match(got.failed[0].why, /could not be opened here/u);
    assert.deepEqual(names(), []);
  });
});

describe("zclaude sync login", () => {
  let home;
  let env;
  let drive;
  const mini = createDeviceKey();
  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
    drive = fakeDrive();
    await updateSyncState(
      () => ({ machine: "m-here", fsm: { state: "idle", failures: 0, retryAt: null, rejected: 0 } }),
      env,
    );
    await drive.create(
      "device-m-here.json",
      JSON.stringify({ v: 1, machine: "m-here", label: "here", publicKey: "x", at: 1 }),
    );
    await drive.create(
      "device-m-mini.json",
      JSON.stringify({ v: 1, machine: "m-mini", label: "mini", publicKey: mini.publicKey, at: 2 }),
    );
    await putRegistered({ name: "work", provider: "anthropic", dir: join(home.dir, "work"), account: ACCOUNT }, env);
    await putRegistered(
      {
        name: "home",
        provider: "anthropic",
        dir: join(home.dir, "home"),
        account: { ...ACCOUNT, organizationUuid: "org-2", organization: "personal" },
      },
      env,
    );
  });
  afterEach(() => home.cleanup());

  /** A mint that answers as `owner` for every account, without a browser. */
  const mintAs = (owner) => async () => ({
    blob: { claudeAiOauth: { accessToken: "t", refreshToken: "r", expiresAt: 9e15 } },
    owner,
  });
  /** The mini picking its logins up on the first wait. */
  const miniPicksUp = async () => {
    for (const file of drive.files.values()) if (file.name.startsWith("login-m-mini-")) await drive.remove(file.id);
  };
  const login = (args, extra = {}) =>
    captureOutput(() =>
      cmdSyncGroup(
        { env, options: { args: ["login", ...args] } },
        { interactive: true, connect: async () => ({ drive }), sleep: miniPicksUp, waitMs: 10_000, ...extra },
      ),
    );

  it("signs every Claude account in for the machine named, refusing one minted as the wrong account", async () => {
    const { out, err, value } = await login(["mini"], { mint: mintAs(ACCOUNT) });
    assert.equal(value, 2, "a failure is a non-zero exit");
    assert.match(err, /work: sent to mini/u);
    assert.match(err, /home: this login is me@x\.y · Acme, not home's \(me@x\.y · personal\)/u);
    assert.match(out, /^1 of 2 accounts signed in on mini$/mu);
    assert.match(out, /failed +home: .*→ zclaude sync login mini home/u);
  });

  it("names the machines there are when the one asked for is not one", async () => {
    await assert.rejects(login(["air"], { mint: mintAs(ACCOUNT) }), /No machine called "air"/u);
  });

  it("says what is still waiting when the machine does not pick it up in time", async () => {
    const { out } = await login(["mini", "work"], { mint: mintAs(ACCOUNT), sleep: async () => {}, waitMs: 10 });
    assert.match(out, /waiting +work .*installs them when it next syncs/u);
    assert.ok(drive.files.values().some((file) => file.name === loginName("m-mini", "work")));
  });
});
