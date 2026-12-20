// Signing another machine's Claude accounts in from this one (sync/remote-login.js,
// `zclaude sync login`). The OAuth round trip runs against a real localhost
// listener with Anthropic faked; the vault is the in-memory Drive the sync
// tests share; no Keychain is reached (ZCLAUDE_NO_KEYCHAIN, file stores).

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, writeFile, mkdir } from "node:fs/promises";
import { join } from "node:path";
import { request as httpRequest } from "node:http";
import { afterEach, beforeEach, describe, it } from "node:test";

import { cmdSyncGroup, machineNamed } from "../src/sync-commands.js";
import { createDeviceKey } from "../src/sync/crypto.js";
import { readSyncState, updateSyncState } from "../src/sync/engine.js";
import { forgetDevices, listDevices, publishDevice, reconcileDevice } from "../src/sync/devices.js";
import { putRegistered } from "../src/profiles/registry.js";
import {
  checkOwner,
  LOGIN_TTL_MS,
  loginName,
  mintLogins,
  PASTE_REDIRECT,
  openLogin,
  receiveLogins,
  SCOPES,
  sealLogin,
  sendLogin,
  writeProfileLogin,
  WrongAccount,
} from "../src/sync/remote-login.js";
import { captureOutput, isolatedEnv, tempHome } from "./helpers.js";
import { fakeDrive } from "./sync-fixtures.js";

const LINUX = "linux";
const ACCOUNT = { accountUuid: "acct-1", organizationUuid: "org-1", email: "me@x.y", organization: "Acme" };

/** Anthropic's two endpoints, answering as for `owner`, and recording what they were sent. */
function anthropic({ owner = ACCOUNT, owners = null, tokenStatus = 200 } = {}) {
  const sent = [];
  const queue = owners ? [...owners] : null;
  let answering = owner;
  const fetchImpl = async (url, init) => {
    sent.push({ url: String(url), body: init?.body ? JSON.parse(init.body) : null, headers: init?.headers });
    if (String(url).includes("/oauth/token")) {
      const body = { access_token: "at-new", refresh_token: "rt-new", expires_in: 28_800, scope: SCOPES.join(" ") };
      return Response.json(body, { status: tokenStatus });
    }
    if (queue) answering = queue.shift() ?? answering;
    const profile = {
      account: { uuid: answering.accountUuid, email: answering.email, has_claude_max: true },
      organization: {
        uuid: answering.organizationUuid,
        name: answering.organization,
        rate_limit_tier: "default_claude_max_20x",
      },
    };
    return Response.json(profile, { status: 200 });
  };
  return { sent, fetchImpl };
}

/**
 * Play a browser in one profile: open an account's link, follow it to Claude's
 * authorize page, and come back to the redirect with `params` (the code, by
 * default). Returns what Claude was asked and the page the browser ends on.
 */
async function consent(link, params = null) {
  const opened = await fetch(link, { redirect: "manual" });
  const asked = new URL(opened.headers.get("location"));
  const back = new URL(asked.searchParams.get("redirect_uri"));
  const query = new URLSearchParams(params ?? { code: "the-code" });
  if (!query.has("state")) query.set("state", asked.searchParams.get("state"));
  back.search = query.toString();
  const landed = await fetch(back);
  return { asked, status: landed.status, page: await landed.text() };
}

/** A request to the local server as a browser on another machine sends it: with that machine's name for this one. */
function askAs(host, port, path, { method = "GET", body = null } = {}) {
  return new Promise((resolve, reject) => {
    const req = httpRequest({ host: "127.0.0.1", port, path, method, headers: { host: `${host}:${port}` } }, (res) => {
      let text = "";
      res.setEncoding("utf8");
      res.on("data", (chunk) => {
        text += chunk;
      });
      res.on("end", () => resolve({ status: res.statusCode, headers: res.headers, body: text }));
    });
    req.on("error", reject);
    req.end(body ?? undefined);
  });
}

const OTHER = { accountUuid: "acct-9", organizationUuid: "org-9", email: "else@x.y", organization: "Else" };
const HOME = { ...ACCOUNT, organizationUuid: "org-2", organization: "personal" };
/** Two accounts as `sync login` asks for them, each checked against its own record. */
const twoAccounts = () => [
  {
    name: "work",
    email: ACCOUNT.email,
    organization: ACCOUNT.organization,
    check: (owner) => checkOwner(owner, { name: "work", account: ACCOUNT }),
  },
  {
    name: "home",
    email: HOME.email,
    organization: HOME.organization,
    check: (owner) => checkOwner(owner, { name: "home", account: HOME }),
  },
];

describe("signing a batch of accounts in from one page", () => {
  it("lists every account with its own link, takes a retry after another account, and says Done once all are in", async () => {
    const fake = anthropic({ owners: [OTHER, ACCOUNT, HOME] });
    const settled = [];
    const wrong = [];
    let opened = "";
    const checks = [];
    const minted = await mintLogins({
      accounts: twoAccounts(),
      machine: "mini",
      timeoutMs: 5000,
      fetchImpl: fake.fetchImpl,
      now: () => 1000,
      openUrl: (url) => {
        opened = url;
      },
      onSettled: (name, login) => {
        settled.push([name, login.owner.organization]);
      },
      onWrong: (name, why) => {
        wrong.push([name, why]);
      },
      onPage: (page, links) => {
        checks.push(
          (async () => {
            const list = await (await fetch(page)).text();
            assert.match(list, /Sign in 2 Claude accounts for mini/u);
            assert.match(list, /me@x\.y/u);
            assert.equal(list.match(/data-copy=/gu)?.length, 2, "a Copy button per account");
            assert.ok(list.includes(links.get("work")) && list.includes(links.get("home")));

            const first = await consent(links.get("work"));
            assert.match(first.page, /That was another account/u);
            assert.match(first.page, /else@x\.y · Else/u);
            assert.match(first.page, /browser profile where <b>me@x\.y<\/b> is signed in/u);
            assert.ok(first.page.includes(links.get("work")), "with the same link to try again");
            const state = await (await fetch(`${page}state`)).json();
            assert.deepEqual(
              state.accounts.map((one) => [one.name, one.status]),
              [
                ["work", "wrong"],
                ["home", "waiting"],
              ],
            );

            const again = await consent(links.get("work"));
            assert.match(again.page, /Signed in/u);
            assert.equal(again.asked.searchParams.get("login_hint"), "me@x.y");
            assert.equal(again.asked.searchParams.get("client_id"), "9d1c250a-e61b-44d9-88ed-5944d1962f5e");
            assert.equal(again.asked.searchParams.get("scope"), SCOPES.join(" "));
            assert.match(again.asked.searchParams.get("redirect_uri"), /^http:\/\/localhost:\d+\/callback$/u);
            assert.notEqual(
              again.asked.searchParams.get("state"),
              first.asked.searchParams.get("state"),
              "a fresh attempt",
            );
            const exchange = fake.sent.findLast((one) => one.url.includes("/oauth/token")).body;
            const challenge = createHash("sha256").update(exchange.code_verifier).digest("base64url");
            assert.equal(
              challenge,
              again.asked.searchParams.get("code_challenge"),
              "the verifier answers this attempt's challenge",
            );

            assert.match((await consent(links.get("home"))).page, /Signed in/u);
            assert.equal((await (await fetch(`${page}state`)).json()).finished, true, "the list now says Done");
          })(),
        );
      },
    });
    await Promise.all(checks);
    assert.match(opened, /^http:\/\/localhost:\d+\/[\w-]+\/$/u, "the list is what opens");
    assert.deepEqual(settled, [
      ["work", "Acme"],
      ["home", "personal"],
    ]);
    assert.deepEqual(wrong, [["work", "that was else@x.y · Else"]]);
    assert.deepEqual(minted.get("work").owner, ACCOUNT);
    assert.deepEqual(minted.get("work").blob.claudeAiOauth, {
      accessToken: "at-new",
      refreshToken: "rt-new",
      expiresAt: 1000 + 28_800_000,
      scopes: [...SCOPES],
      subscriptionType: "max",
      rateLimitTier: "default_claude_max_20x",
    });
  });

  it("refuses a return it did not ask for, keeps a refused consent open to a retry, and ends on Finish now", async () => {
    const fake = anthropic();
    const checks = [];
    const minted = await mintLogins({
      accounts: twoAccounts().slice(0, 1),
      timeoutMs: 5000,
      fetchImpl: fake.fetchImpl,
      onPage: (page, links) => {
        checks.push(
          (async () => {
            const forged = await fetch(`${new URL(page).origin}/callback?code=x&state=forged`);
            assert.equal(forged.status, 400);
            const refused = await consent(links.get("work"), { error: "access_denied" });
            assert.match(refused.page, /Not signed in/u);
            assert.match(refused.page, /Try again/u);
            await fetch(`${page}finish`, { method: "POST" });
          })(),
        );
      },
    });
    await Promise.all(checks);
    assert.match(minted.get("work").why, /access_denied/u);
    assert.equal(fake.sent.length, 0, "nothing was exchanged");
  });

  it("over the network, sends Claude's answer to its code page and takes the code pasted into the row", async () => {
    const fake = anthropic();
    const checks = [];
    let lanPages = [];
    const minted = await mintLogins({
      accounts: twoAccounts().slice(0, 1),
      here: () => false,
      timeoutMs: 5000,
      fetchImpl: fake.fetchImpl,
      onPage: (page, links, served) => {
        lanPages = served;
        checks.push(
          (async () => {
            const url = new URL(page);
            // A browser on another machine: the request names this machine by its network name.
            const remote = (path, init = {}) => askAs("mini.lan", url.port, path, init);
            const list = await remote(url.pathname);
            assert.match(list.body, /Paste the code Claude shows/u);
            assert.ok(
              list.body.includes(`http://mini.lan:${url.port}${url.pathname}a/1`),
              "links in the address it was opened at",
            );
            const early = await remote(`${url.pathname}code/1`, { method: "POST", body: "x" });
            assert.equal(early.status, 409, "a code before its link has nothing to answer");
            const opened = await remote(`${url.pathname}a/1`);
            const asked = new URL(opened.headers.location);
            assert.equal(asked.searchParams.get("redirect_uri"), PASTE_REDIRECT);
            const done = await remote(`${url.pathname}code/1`, {
              method: "POST",
              body: `the-code#${asked.searchParams.get("state")}`,
            });
            assert.deepEqual(JSON.parse(done.body), { status: "done", detail: null });
          })(),
        );
      },
    });
    await Promise.all(checks);
    assert.ok(lanPages.length > 0 && lanPages.every((one) => /^http:\/\/[^/]+:\d+\/[\w-]+\/$/u.test(one)));
    assert.deepEqual(minted.get("work").owner, ACCOUNT);
    const exchange = fake.sent.find((one) => one.url.includes("/oauth/token")).body;
    assert.equal(exchange.code, "the-code");
    assert.equal(exchange.redirect_uri, PASTE_REDIRECT, "exchanged for the redirect Claude was asked for");
  });

  it("ends when nobody comes back, naming what is left", async () => {
    const minted = await mintLogins({ accounts: twoAccounts(), timeoutMs: 50, fetchImpl: anthropic().fetchImpl });
    assert.match(minted.get("home").why, /not signed in before the batch ended/u);
  });

  it("says plainly when Claude will not exchange the code, and leaves the account to try again", async () => {
    const checks = [];
    const minted = await mintLogins({
      accounts: twoAccounts().slice(0, 1),
      timeoutMs: 5000,
      fetchImpl: anthropic({ tokenStatus: 400 }).fetchImpl,
      onPage: (page, links) => {
        checks.push(
          (async () => {
            assert.match((await consent(links.get("work"))).page, /would not exchange the sign-in/u);
            await fetch(`${page}finish`, { method: "POST" });
          })(),
        );
      },
    });
    await Promise.all(checks);
    assert.match(minted.get("work").why, /HTTP 400/u);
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

  it("gives a profile bound to no account nothing to take: it has nothing to check a login against", () => {
    assert.throws(
      () => checkOwner(ACCOUNT, { name: "new", account: null }),
      (error) => !(error instanceof WrongAccount) && /"new" is not bound to an account yet/u.test(error.message),
    );
  });
});

describe("sealing a login to one machine", () => {
  const blob = { claudeAiOauth: { accessToken: "a", refreshToken: "r", expiresAt: 5 } };

  it("opens on that machine only, and only under its own name", () => {
    const mini = createDeviceKey();
    const air = createDeviceKey();
    const sealed = sealLogin({
      blob,
      owner: ACCOUNT,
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
    assert.deepEqual(openLogin(sealed.name, body, mini), {
      blob,
      owner: { accountUuid: ACCOUNT.accountUuid, organizationUuid: ACCOUNT.organizationUuid },
    });
    assert.doesNotMatch(sealed.text, /acct-1|org-1/u, "whose it is is sealed too");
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

  const record = (name) => ({ name, dir: join(home.dir, name), provider: "anthropic", account: ACCOUNT });
  const send = (machine, profile, { now = 0, key = device.publicKey, replace = false, owner = ACCOUNT } = {}) =>
    sendLogin(drive, sealLogin({ blob, owner, machine, publicKey: key, profile, from: "m-here", replace, now }));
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

  it("never installs a login for another account than the profile's, nor for a profile bound to none", async () => {
    await send("m-me", "work", { owner: { ...ACCOUNT, organizationUuid: "org-other" } });
    const got = await receive(["work"]);
    assert.deepEqual(got.installed, []);
    assert.match(got.failed[0].why, /not installed: this login is .* not work's/u);
    assert.deepEqual(names(), [], "and it does not wait in the vault");
  });

  it("takes a login sent to an id this machine once had, sealed to its key", async () => {
    await send("m-old", "work");
    const got = await receiveLogins(drive, {
      files: [...drive.files.values()].map(({ id, name }) => ({ id, name })),
      machine: "m-me",
      former: ["m-old"],
      device,
      now: 1000,
      getRecord: async (name) => record(name),
      install: (one, login, { replace }) => writeProfileLogin(one, login, { env, platform: LINUX, replace, now: 1000 }),
    });
    assert.deepEqual(got.installed, ["work"]);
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

  /** A batch that answers as `owner` for every account, without a browser. */
  const mintAs =
    (owner) =>
    async ({ accounts, onPage, onSettled, onWrong }) => {
      onPage(
        "http://localhost:1/k/",
        new Map(accounts.map((one) => [one.name, `http://localhost:1/k/a/${one.name}`])),
        ["http://192.168.0.9:1/k/"],
      );
      const results = new Map();
      for (const one of accounts) {
        try {
          one.check(owner);
          const minted = { blob: { claudeAiOauth: { accessToken: "t", refreshToken: "r", expiresAt: 9e15 } }, owner };
          await onSettled(one.name, minted);
          results.set(one.name, minted);
        } catch (error) {
          const why = `that was ${owner.email} · ${owner.organization}`;
          if (!(error instanceof WrongAccount)) throw error;
          onWrong(one.name, why);
          results.set(one.name, { why });
        }
      }
      return results;
    };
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
    assert.match(
      err,
      /Sign in 2 accounts for mini:\n.*from any device on your network: http:\/\/192\.168\.0\.9:1\/k\//u,
    );
    assert.match(err, /on this machine: http:\/\/localhost:1\/k\//u);
    assert.match(err, /work +http:\/\/localhost:1\/k\/a\/work +me@x\.y · Acme/u, "each account's own link");
    assert.match(err, /work: signed in, sent to mini/u);
    assert.match(err, /home: that was me@x\.y · Acme; its link still works/u);
    assert.match(out, /^1 of 2 accounts signed in on mini$/mu);
    assert.match(out, /failed +home: that was me@x\.y · Acme +→ zclaude sync login mini home/u);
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

describe("which machine a name means", () => {
  const devices = [
    { machine: "05813dae", label: "vrmacmini.local" },
    { machine: "1b1ed81f", label: "MacBook-Pro.local" },
    { machine: "77aa0000", label: "air.local" },
  ];
  const named = (wanted) => machineNamed(devices, wanted)?.label ?? null;

  it("takes the label, its start or the machine id first", () => {
    assert.equal(named("MacBook-Pro.local"), "MacBook-Pro.local");
    assert.equal(named("macbook"), "MacBook-Pro.local");
    assert.equal(named("0581"), "vrmacmini.local");
  });

  it("takes the name you reach it by over SSH when only one machine's label holds it", () => {
    assert.equal(named("mini"), "vrmacmini.local");
    assert.equal(named("mini.gramini.lan"), "vrmacmini.local");
  });

  it("refuses a part more than one machine's label holds", () => {
    assert.equal(named("local"), null);
    assert.equal(named("srv1"), null);
  });
});

describe("this machine's identity in the vault", () => {
  let home;
  let env;
  beforeEach(async () => {
    home = await tempHome();
    env = isolatedEnv(home.dir);
  });
  afterEach(() => home.cleanup());

  it("is one id, made once and kept: every read answers the same", async () => {
    // Made on every read, `sync on` published its device under one id and saved another (19 Dec 2026).
    const first = (await readSyncState(env)).machine;
    assert.equal((await readSyncState(env)).machine, first);
    assert.equal((await updateSyncState(() => ({}), env)).machine, first);
  });

  it("writes its own record when missing, and names the ids it once had under the same key", async () => {
    const drive = fakeDrive();
    const me = createDeviceKey();
    await publishDevice(drive, { machine: "m-old", label: "mini", publicKey: me.publicKey, now: 1 });
    await publishDevice(drive, { machine: "m-air", label: "air", publicKey: createDeviceKey().publicKey, now: 2 });
    const files = await drive.list();
    const former = await reconcileDevice(drive, files, { machine: "m-new", label: "mini", publicKey: me.publicKey });
    assert.deepEqual(former, ["m-old"], "another machine's record is not its own");
    assert.ok((await listDevices(drive)).some((one) => one.machine === "m-new"));
    await forgetDevices(drive, await drive.list(), former);
    assert.deepEqual(
      (await listDevices(drive)).map((one) => one.machine).toSorted((a, b) => a.localeCompare(b)),
      ["m-air", "m-new"],
    );
    assert.deepEqual(
      await reconcileDevice(drive, await drive.list(), { machine: "m-new", label: "mini", publicKey: me.publicKey }),
      [],
      "nothing to put right the second time",
    );
  });
});
