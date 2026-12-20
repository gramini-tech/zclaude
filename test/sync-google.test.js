/* eslint-disable unicorn/no-top-level-assignment-in-function -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// Google sign-in and the Drive app folder, against a fake Google on
// 127.0.0.1: the published client and its cache, the loopback redirect with
// PKCE, token refresh, and each Drive call.

import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, afterEach, before, describe, it } from "node:test";

import {
  CLIENT_CONFIG_URL,
  createAuth,
  createDrive,
  landingPage,
  loadClient,
  pastedQuery,
  SCOPES,
  SignedOut,
  signIn,
} from "../src/sync/google.js";
import { clientCachePath } from "../src/sync/paths.js";
import { challengeOf, idToken, parseMultipart, startFakeGoogle } from "./sync-fixtures.js";

const DAY = 86_400_000;
const T0 = 1_800_000_000_000;
const GOOGLE = {
  client_id: "client-1",
  client_secret: "secret-1",
  auth_uri: "https://accounts.google.com/o/oauth2/v2/auth",
  token_uri: "https://oauth2.googleapis.com/token",
  revoke_uri: "https://oauth2.googleapis.com/revoke",
};

let google;
const hits = (path) => google.requests.filter((request) => request.path === path);

/** A token response as Google gives one after a consent. */
const tokens = (over = {}) => ({
  access_token: "access-1",
  expires_in: 3600,
  refresh_token: "refresh-1",
  scope: SCOPES.join(" "),
  id_token: idToken({ email: "someone@example.com" }),
  ...over,
});

before(async () => {
  google = await startFakeGoogle();
});
after(async () => google.close());

async function freshHome(prefix) {
  const dir = await mkdtemp(join(tmpdir(), `zclaude-sync-${prefix}-`));
  return {
    dir,
    env: { HOME: dir, ZCLAUDE_HOME: join(dir, ".zclaude"), ZCLAUDE_NO_KEYCHAIN: "1", PATH: "" },
    cleanup: () => rm(dir, { recursive: true, force: true }),
  };
}

describe("loadClient", () => {
  let home;
  before(async () => {
    home = await freshHome("client");
  });
  after(() => home.cleanup());
  const published = (over = {}) => ({ ...home.env, ZCLAUDE_GOOGLE_CLIENT_URL: google.url("/client.json"), ...over });
  const neverFetch = async () => {
    throw new Error("fetched");
  };

  it("takes the client from the environment, and fetches nothing", async () => {
    const client = await loadClient({
      env: { ...home.env, ZCLAUDE_GOOGLE_CLIENT_ID: "env-id", ZCLAUDE_GOOGLE_CLIENT_SECRET: "env-secret" },
      fetchImpl: neverFetch,
    });
    assert.deepEqual(client, { ...GOOGLE, client_id: "env-id", client_secret: "env-secret" });
    await assert.rejects(readFile(clientCachePath(home.env)));
  });

  it("falls back to the published client when only one of the two is set", async () => {
    const before = hits("/client.json").length;
    const client = await loadClient({ env: published({ ZCLAUDE_GOOGLE_CLIENT_ID: "env-id" }), now: T0 });
    assert.equal(client.client_id, "client-1");
    assert.equal(hits("/client.json").length, before + 1);
  });

  it("fetches the published client and caches it for a day", async () => {
    await rm(clientCachePath(home.env), { force: true });
    const before = hits("/client.json").length;
    assert.equal(CLIENT_CONFIG_URL, "https://gramini.com/zclaude/google-oauth.json");
    const client = await loadClient({ env: published(), now: T0 });
    assert.equal(client.client_id, "client-1");
    assert.equal(client.auth_uri, google.url("/auth"));
    assert.equal(hits("/client.json").length, before + 1);
    const cached = JSON.parse(await readFile(clientCachePath(home.env), "utf8"));
    assert.deepEqual(cached, { fetchedAt: T0, config: client });
    google.behaviour.client = { client_id: "client-2", client_secret: "secret-2" };
    assert.equal((await loadClient({ env: published(), now: T0 + DAY - 1 })).client_id, "client-1");
    assert.equal((await loadClient({ env: published(), now: T0 + DAY - 1 })).client_id, "client-1");
    assert.equal(hits("/client.json").length, before + 1, "inside a day nothing is fetched");
    assert.equal((await loadClient({ env: published(), now: T0 + DAY })).client_id, "client-2");
    assert.equal(hits("/client.json").length, before + 2, "a day old: fetched again");
  });

  it("uses the cache when the fetch fails, and throws when there is nothing cached", async () => {
    // Nothing listens on port 1: the fetch is refused on the loopback.
    const env = { ...home.env, ZCLAUDE_GOOGLE_CLIENT_URL: "http://127.0.0.1:1/client.json" };
    await rm(clientCachePath(env), { force: true });
    await assert.rejects(loadClient({ env, now: T0 }), /Could not read zclaude's Google sign-in settings/u);
    await assert.rejects(loadClient({ env, now: T0 }), (error) => error.message.includes(CLIENT_CONFIG_URL));
    await rm(join(home.dir, ".zclaude"), { recursive: true, force: true });
    await assert.rejects(loadClient({ env, now: T0 }), /Could not read/u);
    google.behaviour.client = { client_id: "client-3", client_secret: "secret-3" };
    const client = await loadClient({ env: published(), now: T0 + 3 * DAY });
    assert.equal(client.client_id, "client-3");
    const stale = await loadClient({ env, now: T0 + 9 * DAY });
    assert.deepEqual(stale, client, "nine days old, and still what there is");
  });

  it("uses the cache when what is fetched is not a client, and says what was answered", async () => {
    const client = await loadClient({ env: published(), now: T0 + 10 * DAY });
    google.behaviour.client = { client_id: "" };
    assert.deepEqual(await loadClient({ env: published(), now: T0 + 11 * DAY }), client);
    await rm(join(home.dir, ".zclaude"), { recursive: true, force: true });
    await assert.rejects(loadClient({ env: published(), now: T0 + 11 * DAY }), /answered 200/u);
    google.behaviour.client = { client_id: "client-4", client_secret: "secret-4" };
  });
});

describe("signIn", () => {
  let home;
  let env;
  /** Where the browser is sent; the test is the browser, and answers with `answer`. */
  let authUrl;
  let seen;
  let homeOf;

  const answerWith = (answer) => async (href) => {
    authUrl = new URL(href);
    const redirect = new URL(authUrl.searchParams.get("redirect_uri"));
    assert.equal(redirect.hostname, "127.0.0.1", "Google comes back to a listener on this machine");
    assert.equal((await fetch(redirect)).status, 404, "a request with no code in it is not the answer");
    redirect.search = new URLSearchParams(
      answer ?? { code: "the-code", state: authUrl.searchParams.get("state") },
    ).toString();
    assert.equal((await fetch(redirect)).status, 200);
  };
  const run = (answer, extra = {}) => signIn({ env, openUrl: answerWith(answer), ...extra });
  const lastToken = () => hits("/token").at(-1)?.form;

  before(async () => {
    homeOf = async () => {
      google.behaviour.client = { client_id: "client-1", client_secret: "secret-1" };
      const made = await freshHome("signin");
      env = { ...made.env, ZCLAUDE_GOOGLE_CLIENT_URL: google.url("/client.json") };
      google.behaviour.token = tokens;
      seen = hits("/token").length;
      return made;
    };
    home = await homeOf();
  });
  afterEach(async () => {
    await home.cleanup();
    home = await homeOf();
  });
  after(() => home.cleanup());

  it("signs in through the loopback listener with PKCE, and returns the tokens and the email", async () => {
    const now = Date.now();
    const signed = await run();
    assert.equal(signed.refreshToken, "refresh-1");
    assert.equal(signed.accessToken, "access-1");
    assert.ok(signed.expiresAt >= now + 3_600_000 && signed.expiresAt <= Date.now() + 3_600_000);
    assert.equal(signed.email, "someone@example.com", "read from the ID token");
    assert.equal(hits("/token").length, seen + 1);

    const asked = authUrl.searchParams;
    assert.equal(authUrl.origin + authUrl.pathname, google.url("/auth"));
    assert.equal(asked.get("client_id"), "client-1");
    assert.equal(asked.get("response_type"), "code");
    assert.equal(asked.get("scope"), SCOPES.join(" "));
    assert.equal(asked.get("access_type"), "offline");
    assert.equal(asked.get("prompt"), "consent");
    assert.equal(asked.get("code_challenge_method"), "S256");
    assert.ok(asked.get("state").length >= 20);
    assert.match(asked.get("redirect_uri"), /^http:\/\/127\.0\.0\.1:\d+$/u);

    const form = lastToken();
    assert.equal(form.grant_type, "authorization_code");
    assert.equal(form.code, "the-code");
    assert.equal(form.client_id, "client-1");
    assert.equal(form.client_secret, "secret-1");
    assert.equal(form.redirect_uri, asked.get("redirect_uri"));
    assert.equal(
      challengeOf(form.code_verifier),
      asked.get("code_challenge"),
      "the verifier hashes to the challenge sent",
    );
    assert.equal(hits("/token").at(-1).contentType, "application/x-www-form-urlencoded");
  });

  it("uses the client from the environment when it is set", async () => {
    const fetchImpl = async (url, init) => {
      assert.equal(String(url), GOOGLE.token_uri);
      google.requests.push({ path: "(env) token", form: Object.fromEntries(init.body) });
      return Response.json(tokens());
    };
    const signed = await signIn({
      env: { ...home.env, ZCLAUDE_GOOGLE_CLIENT_ID: "env-id", ZCLAUDE_GOOGLE_CLIENT_SECRET: "env-secret" },
      fetchImpl,
      openUrl: answerWith(),
    });
    assert.equal(signed.refreshToken, "refresh-1");
    assert.equal(authUrl.origin, "https://accounts.google.com");
    assert.equal(google.requests.at(-1).form.client_id, "env-id");
  });

  it("refuses an answer whose state is not the one it asked with, and exchanges nothing", async () => {
    await assert.rejects(run({ code: "the-code", state: "forged" }), /did not match this sign-in/u);
    assert.equal(hits("/token").length, seen);
  });

  it("reports what Google answered instead of a code", async () => {
    await assert.rejects(run({ error: "access_denied" }), /was not completed: access_denied/u);
    assert.equal(hits("/token").length, seen);
  });

  it("gives up when the browser does not come back", async () => {
    await assert.rejects(run(undefined, { timeoutMs: 300, openUrl: () => {} }), /did not come back in time/u);
  });

  it("refuses a consent that leaves out the app folder", async () => {
    google.behaviour.token = tokens({ scope: "openid https://www.googleapis.com/auth/userinfo.email" });
    await assert.rejects(run(), /leave that box ticked/u);
    google.behaviour.token = tokens;
  });

  it("refuses a token response with no refresh token", async () => {
    google.behaviour.token = tokens({ refresh_token: undefined });
    await assert.rejects(run(), /no refresh token/u);
    google.behaviour.token = tokens;
  });

  it("returns no email when the ID token has none, or is not one", async () => {
    google.behaviour.token = tokens({ id_token: idToken({ sub: "123" }) });
    assert.equal((await run()).email, null);
    google.behaviour.token = tokens({ id_token: "not.a.token" });
    assert.equal((await run()).email, null);
    google.behaviour.token = tokens;
  });

  it("takes the address the browser landed on when it is pasted, for a machine reached over SSH", async () => {
    let opened;
    // eslint-disable-next-line unicorn/prefer-promise-with-resolvers -- Promise.withResolvers needs Node 22; the floor is 20.17
    const landed = new Promise((resolve) => {
      opened = resolve;
    });
    let signal;
    const signed = await signIn({
      env,
      openUrl: () => {},
      paste: async (abort) => {
        signal = abort;
        const href = await landed;
        const auth = new URL(href);
        return `${auth.searchParams.get("redirect_uri")}/?code=pasted-code&state=${auth.searchParams.get("state")}`;
      },
      onUrl: (href) => opened(href),
    });
    assert.equal(signed.refreshToken, "refresh-1");
    assert.equal(lastToken().code, "pasted-code");
    assert.equal(signal.aborted, true, "the paste is cancelled once the sign-in is answered");
  });

  it("reads a pasted address as a full URL, a bare query, or one behind a fragment", () => {
    const query = "code=a%20b&state=s1";
    assert.equal(pastedQuery(`http://127.0.0.1:4321/?${query}`).get("code"), "a b");
    assert.equal(pastedQuery(`  ${query}  `).get("state"), "s1");
    assert.equal(pastedQuery(`#${query}`).get("state"), "s1");
    assert.equal(pastedQuery(`?${query}`).get("code"), "a b");
    assert.equal(pastedQuery("").has("code"), false);
    assert.equal(pastedQuery(null).has("code"), false);
    assert.equal(pastedQuery("anything at all").has("code"), false);
  });
});

describe("createAuth", () => {
  let home;
  before(async () => {
    home = await freshHome("auth");
  });
  after(() => home.cleanup());
  const env = () => ({ ...home.env, ZCLAUDE_GOOGLE_CLIENT_ID: "env-id", ZCLAUDE_GOOGLE_CLIENT_SECRET: "env-secret" });

  /** A token endpoint in memory; every request is recorded. */
  function tokenEndpoint(respond, status = 200) {
    const calls = [];
    const fetchImpl = async (url, init = {}) => {
      calls.push({ url: String(url), form: Object.fromEntries(init.body), method: init.method });
      return Response.json(respond(calls.length), { status });
    };
    return { calls, fetchImpl };
  }

  it("caches the access token until a minute before it lapses", async () => {
    const endpoint = tokenEndpoint((count) => ({ access_token: `access-${count}`, expires_in: 3600 }));
    const auth = createAuth("refresh-1", { env: env(), fetchImpl: endpoint.fetchImpl });
    assert.equal(await auth.token(), "access-1");
    assert.equal(await auth.token(), "access-1");
    assert.equal(endpoint.calls.length, 1);
    assert.deepEqual(endpoint.calls[0], {
      url: GOOGLE.token_uri,
      form: {
        client_id: "env-id",
        client_secret: "env-secret",
        grant_type: "refresh_token",
        refresh_token: "refresh-1",
      },
      method: "POST",
    });
    const short = tokenEndpoint((count) => ({ access_token: `access-${count}`, expires_in: 30 }));
    const renewal = createAuth("refresh-1", { env: env(), fetchImpl: short.fetchImpl });
    assert.equal(await renewal.token(), "access-1");
    assert.equal(await renewal.token(), "access-2", "thirty seconds is inside the minute: renewed again");
  });

  it("maps invalid_grant to SignedOut, and anything else to the status Google answered", async () => {
    const revoked = tokenEndpoint(
      () => ({ error: "invalid_grant", error_description: "Token has been expired or revoked." }),
      400,
    );
    await assert.rejects(createAuth("refresh-1", { env: env(), fetchImpl: revoked.fetchImpl }).token(), SignedOut);
    await assert.rejects(
      createAuth("refresh-1", { env: env(), fetchImpl: revoked.fetchImpl }).token(),
      /Google no longer accepts zclaude's sign-in \(Token has been expired or revoked\.\)/u,
    );
    const other = tokenEndpoint(() => ({ error: "invalid_client" }), 401);
    await assert.rejects(createAuth("refresh-1", { env: env(), fetchImpl: other.fetchImpl }).token(), (error) => {
      assert.equal(error instanceof SignedOut, false);
      return /answered 401: invalid_client/u.test(error.message);
    });
    const silent = tokenEndpoint(() => ({}), 503);
    await assert.rejects(
      createAuth("refresh-1", { env: env(), fetchImpl: silent.fetchImpl }).token(),
      /answered 503: no detail/u,
    );
  });

  it("revokes the refresh token at Google, and a failed revoke is only logged", async () => {
    const endpoint = tokenEndpoint(() => ({}));
    const auth = createAuth("refresh-1", { env: env(), fetchImpl: endpoint.fetchImpl });
    await auth.revoke();
    assert.equal(endpoint.calls[0].url, GOOGLE.revoke_uri);
    assert.equal(endpoint.calls[0].form.token, "refresh-1");
    assert.equal(endpoint.calls[0].method, "POST");
    const down = createAuth("refresh-1", {
      env: env(),
      fetchImpl: async () => {
        throw new Error("refused");
      },
    });
    await down.revoke();
  });
});

describe("createDrive", () => {
  const base = () => ({ drive: google.url("/drive"), upload: google.url("/upload") });
  const driveOf = (token = "bearer-1", refresh = token) =>
    createDrive({ token: async () => token, refresh: async () => refresh }, { base: base() });
  const driveCalls = () =>
    google.requests.filter((request) => request.path.startsWith("/drive") || request.path.startsWith("/upload"));

  it("sends the access token with every call", async () => {
    google.folder.clear();
    const drive = driveOf("bearer-1");
    await drive.list();
    await drive.startPageToken();
    await drive.create("a.json", "{}");
    await drive.read("n1");
    await drive.update("n1", "{}");
    await drive.remove("n1");
    assert.ok(driveCalls().length >= 6);
    for (const request of driveCalls()) assert.equal(request.authorization, "Bearer bearer-1");
    assert.deepEqual(await driveOf("bearer-2").list(), []);
    assert.equal(driveCalls().at(-1).authorization, "Bearer bearer-2");
  });

  it("lists every file in the app folder across pages", async () => {
    google.folder.clear();
    const before = hits("/drive/files").length;
    google.behaviour.list = (pageToken) =>
      pageToken === "page-2"
        ? { files: [{ id: "f3", name: "c.json" }] }
        : {
            files: [
              { id: "f1", name: "a.json" },
              { id: "f2", name: "b.json" },
            ],
            nextPageToken: "page-2",
          };
    assert.deepEqual(await driveOf().list(), [
      { id: "f1", name: "a.json" },
      { id: "f2", name: "b.json" },
      { id: "f3", name: "c.json" },
    ]);
    const lists = hits("/drive/files").slice(before);
    assert.equal(lists.length, 2);
    for (const request of lists) {
      assert.equal(request.query.spaces, "appDataFolder");
      assert.equal(request.method, "GET");
    }
    assert.equal(lists[0].query.pageToken, undefined);
    assert.equal(lists[1].query.pageToken, "page-2");
  });

  it("reads a file's content", async () => {
    google.folder.set("f1", { id: "f1", name: "keyring.json", text: '{"v":1}' });
    assert.equal(await driveOf().read("f1"), '{"v":1}');
    const request = hits("/drive/files/f1").at(-1);
    assert.equal(request.query.alt, "media");
    await assert.rejects(
      driveOf().read("nope"),
      (error) => error.status === 404 && /Drive answered 404/u.test(error.message),
    );
  });

  it("creates a file with a multipart body that names it and puts it in the app folder", async () => {
    google.folder.clear();
    const text = '{"v":1,"machine":"a"}';
    const id = await driveOf().create("journal-a.json", text);
    assert.deepEqual(google.folder.get(id), { id, name: "journal-a.json", parents: ["appDataFolder"], text });
    const request = hits("/upload/files").at(-1);
    assert.equal(request.method, "POST");
    assert.equal(request.query.uploadType, "multipart");
    assert.match(request.contentType, /^multipart\/related; boundary=zclaude[0-9a-f]{16}$/u);
    assert.deepEqual(parseMultipart(request.body), { name: "journal-a.json", parents: ["appDataFolder"], text });
  });

  it("replaces a file's content and deletes the file", async () => {
    google.folder.set("f1", { id: "f1", name: "journal-a.json", text: "old" });
    await driveOf().update("f1", "new");
    assert.equal(google.folder.get("f1").text, "new");
    const update = hits("/upload/files/f1").at(-1);
    assert.equal(update.method, "PATCH");
    assert.equal(update.query.uploadType, "media");
    assert.equal(update.body, "new");
    assert.equal(update.contentType, "application/json; charset=utf-8");
    await driveOf().remove("f1");
    assert.equal(google.folder.has("f1"), false);
    assert.equal(hits("/drive/files/f1").at(-1).method, "DELETE");
  });

  it("follows changes across pages to the token the next ask starts from", async () => {
    google.behaviour.changes = (pageToken) =>
      pageToken === "page-2"
        ? { newStartPageToken: "new-start", changes: [{ fileId: "f2", file: { name: "b.json" } }] }
        : {
            nextPageToken: "page-2",
            changes: [
              { fileId: "f1", file: { name: "a.json" } },
              { fileId: "f9", removed: true },
            ],
          };
    assert.deepEqual(await driveOf().changes("page-1"), {
      names: ["a.json", "f9", "b.json"],
      pageToken: "new-start",
    });
    const changes = hits("/drive/changes");
    assert.deepEqual(
      changes.map((request) => request.query.pageToken),
      ["page-1", "page-2"],
    );
    for (const request of changes) assert.equal(request.query.spaces, "appDataFolder");
    assert.equal(await driveOf().startPageToken(), "start-1");
    google.behaviour.changes = () => ({ newStartPageToken: "new-start", changes: [] });
  });

  it("on a 401 takes a fresh access token once and sends the call again; a second 401 is the error", async () => {
    google.folder.clear();
    google.behaviour.status.start = 401;
    let held = "stale";
    const auth = {
      token: async () => held,
      refresh: async () => {
        held = "fresh";
        return held;
      },
    };
    const drive = createDrive(auth, { base: base() });
    const before = driveCalls().length;
    await assert.rejects(drive.startPageToken(), /Drive answered 401/u);
    assert.deepEqual(
      driveCalls()
        .slice(before)
        .map((request) => request.authorization),
      ["Bearer stale", "Bearer fresh"],
      "one retry, on the new token",
    );

    // The refusal was the held token's alone: the retry goes through, and the call resolves.
    google.behaviour.status.start = (request) => (request.authorization === "Bearer stale" ? 401 : 200);
    held = "stale";
    const again = driveCalls().length;
    assert.equal(await drive.startPageToken(), "start-1");
    assert.deepEqual(
      driveCalls()
        .slice(again)
        .map((request) => request.authorization),
      ["Bearer stale", "Bearer fresh"],
    );
    delete google.behaviour.status.start;
  });

  it("says which call failed, with the status", async () => {
    google.behaviour.status.list = 500;
    try {
      await assert.rejects(
        driveOf().list(),
        (error) => error.status === 500 && /Drive answered 500/u.test(error.message),
      );
    } finally {
      google.behaviour.status.list = undefined;
    }
  });
});

describe("the page the browser lands on", () => {
  // Signing in is not the end of `sync on`; the page must never read as done.
  it("says one step is left and names where it is, the editor or the terminal", () => {
    const editor = landingPage(true, "VS Code");
    assert.match(editor, /Almost done/u);
    assert.match(editor, /Go back to <b>VS Code<\/b>/u);
    assert.match(editor, /recovery passphrase/u);
    assert.doesNotMatch(editor, /<h1>[^<]*signed in/iu, "the heading is not the sign-in, which is not the end");
    assert.match(landingPage(true, "the terminal"), /Go back to <b>the terminal<\/b>/u);
    assert.match(landingPage(false, "VS Code"), /Sign-in was not completed/u);
    assert.match(
      editor,
      /<link rel="icon" href="data:image\/svg\+xml,/u,
      "an inline icon: no request to a listener that has closed",
    );
  });
});
