// Google sign-in and the Drive app folder, for sync.
//
// The sign-in is Google's flow for installed apps, run entirely on this machine:
// the browser opens Google's consent page, Google redirects to a one-time
// listener on 127.0.0.1, and the code is exchanged for tokens with PKCE. No
// server of ours is involved, so nothing about the user's Google account ever
// reaches Gramini. The OAuth client (an installed-app client, whose secret
// Google documents as not confidential) is read from gramini.com rather than
// committed here, so rotating it is a file change and not a release.
//
// Drive is used through its REST API with the drive.appdata scope only: the
// hidden folder that belongs to this app, which no other app can read and in
// which this app sees nothing of the user's own files.

import { createHash, randomBytes } from "node:crypto";
import { faviconDataUrl } from "../ui/logo.js";
import { createServer } from "node:http";

import { log } from "../logger.js";
import { readJson, writeJsonAtomic } from "../store.js";
import { clientCachePath } from "./paths.js";

/** Where the OAuth client is published. */
export const CLIENT_CONFIG_URL = "https://gramini.com/zclaude/google-oauth.json";
/** The scopes asked for: who signed in, and the app folder. Nothing else in the user's Drive. */
export const SCOPES = Object.freeze([
  "openid",
  "https://www.googleapis.com/auth/userinfo.email",
  "https://www.googleapis.com/auth/drive.appdata",
]);
const APPDATA_SCOPE = "https://www.googleapis.com/auth/drive.appdata";
const DRIVE = "https://www.googleapis.com/drive/v3";
const UPLOAD = "https://www.googleapis.com/upload/drive/v3";
/** A cached client config older than this is refetched when gramini.com answers; otherwise it is used as it is. */
const CLIENT_CACHE_MS = 86_400_000;
/** Each Google request's ceiling: Drive answers small requests in well under a second. */
const REQUEST_TIMEOUT_MS = 20_000;
/** How long the sign-in waits for the browser to come back. */
const SIGN_IN_TIMEOUT_MS = 300_000;

/** The Google account no longer lets zclaude in (revoked, password change, six months unused). */
export class SignedOut extends Error {
  constructor(detail) {
    super(`Google no longer accepts zclaude's sign-in (${detail}). Run \`zclaude sync on\` to sign in again.`);
    this.name = "SignedOut";
  }
}

function validClient(config) {
  const ok = (value) => typeof value === "string" && value.length > 0;
  return config && ok(config.client_id) && ok(config.client_secret) && ok(config.auth_uri) && ok(config.token_uri)
    ? config
    : null;
}

/**
 * The OAuth client: the environment's (for a self-hosted client), else the
 * published one, cached for a day and used from the cache when gramini.com
 * cannot be reached.
 * @param {{env?: NodeJS.ProcessEnv, fetchImpl?: typeof fetch, now?: number}} [options]
 */
export async function loadClient({ env = process.env, fetchImpl = fetch, now = Date.now() } = {}) {
  if (env.ZCLAUDE_GOOGLE_CLIENT_ID && env.ZCLAUDE_GOOGLE_CLIENT_SECRET) {
    return {
      client_id: env.ZCLAUDE_GOOGLE_CLIENT_ID,
      client_secret: env.ZCLAUDE_GOOGLE_CLIENT_SECRET,
      auth_uri: "https://accounts.google.com/o/oauth2/v2/auth",
      token_uri: "https://oauth2.googleapis.com/token",
      revoke_uri: "https://oauth2.googleapis.com/revoke",
    };
  }
  const cached = await readJson(clientCachePath(env));
  if (validClient(cached?.config) && now - Number(cached.fetchedAt) < CLIENT_CACHE_MS) return cached.config;
  try {
    const response = await fetchImpl(env.ZCLAUDE_GOOGLE_CLIENT_URL || CLIENT_CONFIG_URL, {
      signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
    });
    const config = validClient(response.ok ? await response.json() : null);
    if (!config) throw new Error(`answered ${response.status}`);
    await writeJsonAtomic(clientCachePath(env), { fetchedAt: now, config }, { mode: 0o600 });
    return config;
  } catch (error) {
    if (validClient(cached?.config)) {
      log.warn("sync", "client config not refreshed; using the cached one", { error });
      return cached.config;
    }
    throw new Error(`Could not read zclaude's Google sign-in settings from ${CLIENT_CONFIG_URL}: ${error.message}`, {
      cause: error,
    });
  }
}

const base64url = (buffer) => Buffer.from(buffer).toString("base64url");

/** The email in an ID token Google just handed over TLS; its signature needs no check on that path (OIDC 3.1.3.7). */
function emailOf(idToken) {
  try {
    const payload = JSON.parse(Buffer.from(String(idToken).split(".", 2)[1] ?? "", "base64url").toString("utf8"));
    return typeof payload.email === "string" ? payload.email : null;
  } catch {
    return null;
  }
}

/**
 * A promise with its settle functions outside it (Promise.withResolvers, which Node 20 lacks).
 * @returns {{promise: Promise<URLSearchParams>, resolve: (value: URLSearchParams) => void, reject: (error: Error) => void}}
 */
function deferred() {
  /** @type {{resolve: (value: URLSearchParams) => void, reject: (error: Error) => void}} */
  let settle = { resolve: () => {}, reject: () => {} };
  const promise = new Promise((resolve, reject) => {
    settle = { resolve, reject };
  });
  return { promise, ...settle };
}

/**
 * The page the browser lands on. Signing in is not the end of `sync on`: the
 * first machine still chooses its recovery passphrase and any other is still
 * approved, both back where the command runs, so the page says one step is
 * left and where, never that it is done.
 * @param {boolean} ok
 * @param {string} returnTo "VS Code" or "the terminal"
 */
export function landingPage(ok, returnTo) {
  const where = returnTo.replaceAll(/[<>&"]/gu, "");
  const body = ok
    ? `<h1>Almost done</h1><p>zclaude is signed in to Google. Go back to <b>${where}</b> to finish setting up sync:</p>
<ul><li>on your first machine, choose a recovery passphrase there;</li><li>on any other, approve it from a machine that already syncs.</li></ul>
<p class="quiet">You can close this tab.</p>`
    : `<h1>Sign-in was not completed</h1><p>Go back to <b>${where}</b> for what to do next.</p>`;
  // zclaude's icon inline: the browser asks for no /favicon.ico from a one-shot
  // listener that has already closed (through an SSH tunnel that printed
  // "channel open failed: Connection refused").
  return `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><link rel="icon" href="${faviconDataUrl()}"><title>zclaude · sign-in</title>
<style>
:root{color-scheme:light dark}
body{margin:0;min-height:100vh;display:grid;place-items:center;font:16px/1.5 system-ui,-apple-system,sans-serif;background:Canvas;color:CanvasText}
main{max-width:34em;padding:2em 2.25em;border:1px solid color-mix(in srgb,CanvasText 15%,transparent);border-radius:12px;box-shadow:0 8px 30px rgb(0 0 0/.12)}
h1{font-size:1.5em;margin:0 0 .5em}ul{padding-left:1.2em}.quiet{opacity:.6;font-size:.9em;margin-bottom:0}
</style><main>${body}</main>`;
}

/** A one-time listener for Google's redirect: resolves with the query of the first request carrying code or error. */
function listenOnce({ timeoutMs, returnTo = "the terminal", port = 0 }) {
  return new Promise((resolve, reject) => {
    const answer = deferred();
    const done = answer.promise;
    const settle = answer;
    const server = createServer((req, res) => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      if (!url.searchParams.has("code") && !url.searchParams.has("error")) {
        res.writeHead(404).end();
        return;
      }
      const ok = url.searchParams.has("code");
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(landingPage(ok, returnTo));
      settle.resolve(url.searchParams);
    });
    const timer = setTimeout(() => settle.reject(new Error("the browser did not come back in time")), timeoutMs);
    timer.unref?.();
    server.on("error", reject);
    server.listen(port, "127.0.0.1", () => {
      const bound = /** @type {import("node:net").AddressInfo} */ (server.address()).port;
      resolve({
        redirectUri: `http://127.0.0.1:${bound}`,
        result: done.finally(() => {
          clearTimeout(timer);
          server.close();
        }),
        // Settles the wait from outside, for an address pasted in instead.
        answer: (params) => settle.resolve(params),
      });
    });
  });
}

/**
 * Sign in with Google in the browser. Returns the refresh token, the email and
 * the first access token.
 *
 * `paste`, when given, also asks for the address the browser lands on: for a
 * machine reached over SSH, whose loopback the browser (on another machine)
 * cannot reach. Google redirects there with the code in the query; whichever
 * arrives first, the listener or the paste, is used.
 * @param {{env?: NodeJS.ProcessEnv, fetchImpl?: typeof fetch, openUrl: (url: string) => unknown, onUrl?: (url: string) => void, timeoutMs?: number, paste?: ((signal: AbortSignal) => Promise<string>) | null, returnTo?: string, port?: number}} options
 *   returnTo: where the person finishes, named on the page the browser lands on; port: the
 *   callback's port, fixed so an SSH tunnel (`zclaude sync add`) can carry the browser's return
 *   from the machine it runs on to this one (0: any free port)
 */
export async function signIn({
  env = process.env,
  fetchImpl = fetch,
  openUrl,
  onUrl,
  timeoutMs = SIGN_IN_TIMEOUT_MS,
  paste = null,
  returnTo = "the terminal",
  port = 0,
}) {
  const client = await loadClient({ env, fetchImpl });
  const verifier = base64url(randomBytes(32));
  const challenge = base64url(createHash("sha256").update(verifier).digest());
  const state = base64url(randomBytes(16));
  const { redirectUri, result, answer } = await listenOnce({ timeoutMs, returnTo, port });
  const url = new URL(client.auth_uri);
  const params = Object.entries({
    client_id: client.client_id,
    redirect_uri: redirectUri,
    response_type: "code",
    scope: SCOPES.join(" "),
    access_type: "offline",
    // A refresh token is issued only on consent; asking again also lets the
    // user see and change what zclaude gets.
    prompt: "consent",
    state,
    code_challenge: challenge,
    code_challenge_method: "S256",
  });
  for (const [key, value] of params) url.searchParams.set(key, value);
  onUrl?.(url.href);
  await Promise.resolve(openUrl(url.href)).catch(() => {});
  const pasting = new AbortController();
  if (paste) {
    paste(pasting.signal)
      .then((text) => answer(pastedQuery(text)))
      .catch(() => {});
  }
  const query = await result.finally(() => pasting.abort());
  if (query.get("error")) throw new Error(`Google sign-in was not completed: ${query.get("error")}.`);
  if (query.get("state") !== state)
    throw new Error("The sign-in answer did not match this sign-in; nothing was stored.");
  const tokens = await tokenRequest(
    client,
    {
      grant_type: "authorization_code",
      code: query.get("code") ?? "",
      code_verifier: verifier,
      redirect_uri: redirectUri,
    },
    { fetchImpl },
  );
  // Google's consent page lets the user untick a scope; without the app
  // folder there is nothing for sync to do.
  if (
    !String(tokens.scope ?? "")
      .split(" ")
      .includes(APPDATA_SCOPE)
  ) {
    throw new Error("zclaude needs access to its own Drive folder to sync; sign in again and leave that box ticked.");
  }
  if (!tokens.refresh_token) throw new Error("Google returned no refresh token; sign in again.");
  return {
    refreshToken: tokens.refresh_token,
    accessToken: tokens.access_token,
    expiresAt: Date.now() + Number(tokens.expires_in ?? 0) * 1000,
    email: emailOf(tokens.id_token),
  };
}

/** The query of a pasted redirect address, or of a bare `code=...&state=...`. */
export function pastedQuery(text) {
  const trimmed = String(text ?? "").trim();
  try {
    return new URL(trimmed).searchParams;
  } catch {
    return new URLSearchParams(trimmed.replace(/^[?#]/u, ""));
  }
}

async function tokenRequest(client, params, { fetchImpl }) {
  const response = await fetchImpl(client.token_uri, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ client_id: client.client_id, client_secret: client.client_secret, ...params }),
    signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
  });
  const body = await response.json().catch(() => ({}));
  if (response.ok) return body;
  if (body.error === "invalid_grant") throw new SignedOut(body.error_description || "invalid_grant");
  throw new Error(`Google's token endpoint answered ${response.status}: ${body.error ?? "no detail"}`);
}

/**
 * Access tokens for a refresh token, renewed a minute before they lapse, so a
 * process that holds one auth asks Google once an hour, not once per call.
 * @param {string} refreshToken
 * @param {{env?: NodeJS.ProcessEnv, fetchImpl?: typeof fetch}} [options]
 */
export function createAuth(refreshToken, { env = process.env, fetchImpl = fetch } = {}) {
  let held = { token: null, expiresAt: 0 };
  async function renew() {
    const client = await loadClient({ env, fetchImpl });
    const body = await tokenRequest(
      client,
      { grant_type: "refresh_token", refresh_token: refreshToken },
      { fetchImpl },
    );
    held = { token: body.access_token, expiresAt: Date.now() + Number(body.expires_in ?? 0) * 1000 };
    return held.token;
  }
  return {
    token: () => (held.token && Date.now() < held.expiresAt - 60_000 ? held.token : renew()),
    /** A fresh access token whatever is held, for an API that refused the held one. */
    refresh: renew,
    /** Revoke the sign-in at Google, so the token is useless wherever a copy was. */
    async revoke() {
      const client = await loadClient({ env, fetchImpl });
      await fetchImpl(client.revoke_uri ?? "https://oauth2.googleapis.com/revoke", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: new URLSearchParams({ token: refreshToken }),
        signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
      }).catch((error) => log.warn("sync", "revoke failed", { error }));
    },
  };
}

/**
 * The app folder: list, read, write and delete small files, and follow changes.
 * @param {{token: () => Promise<string>, refresh: () => Promise<string>}} auth
 * @param {{fetchImpl?: typeof fetch, base?: {drive: string, upload: string}}} [options]
 */
export function createDrive(auth, { fetchImpl = fetch, base = { drive: DRIVE, upload: UPLOAD } } = {}) {
  const send = async (url, init) =>
    fetchImpl(url, {
      ...init,
      headers: { authorization: `Bearer ${await auth.token()}`, ...init.headers },
      signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
    });
  /** A 401 is retried once on a fresh access token; a second one is the error. */
  async function call(url, init = {}) {
    let response = await send(url, init);
    if (response.status === 401) {
      await auth.refresh();
      response = await send(url, init);
    }
    if (!response.ok) {
      const detail = await response.text().catch(() => "");
      throw Object.assign(new Error(`Drive answered ${response.status}: ${detail.slice(0, 200)}`), {
        status: response.status,
      });
    }
    return response;
  }

  return {
    /** Every file in the app folder: id, name, modified and created times. */
    async list() {
      const files = [];
      let pageToken = "";
      do {
        const url = new URL(`${base.drive}/files`);
        url.searchParams.set("spaces", "appDataFolder");
        url.searchParams.set("fields", "nextPageToken,files(id,name,modifiedTime,createdTime)");
        url.searchParams.set("pageSize", "100");
        if (pageToken) url.searchParams.set("pageToken", pageToken);
        const body = /** @type {any} */ (await (await call(url)).json());
        files.push(...(body.files ?? []));
        pageToken = body.nextPageToken ?? "";
      } while (pageToken);
      return files;
    },
    /** A file's content as text. */
    async read(id) {
      return (await call(`${base.drive}/files/${encodeURIComponent(id)}?alt=media`)).text();
    },
    /** Create a file in the app folder; returns its id. */
    async create(name, text) {
      const boundary = `zclaude${randomBytes(8).toString("hex")}`;
      const body = [
        `--${boundary}`,
        "content-type: application/json; charset=utf-8",
        "",
        JSON.stringify({ name, parents: ["appDataFolder"] }),
        `--${boundary}`,
        "content-type: application/json; charset=utf-8",
        "",
        text,
        `--${boundary}--`,
        "",
      ].join("\r\n");
      const response = await call(`${base.upload}/files?uploadType=multipart&fields=id`, {
        method: "POST",
        headers: { "content-type": `multipart/related; boundary=${boundary}` },
        body,
      });
      return /** @type {any} */ (await response.json()).id;
    },
    /** Replace a file's content. */
    async update(id, text) {
      await call(`${base.upload}/files/${encodeURIComponent(id)}?uploadType=media`, {
        method: "PATCH",
        headers: { "content-type": "application/json; charset=utf-8" },
        body: text,
      });
    },
    async remove(id) {
      await call(`${base.drive}/files/${encodeURIComponent(id)}`, { method: "DELETE" });
    },
    /** The token from which changes are reported. */
    async startPageToken() {
      const url = new URL(`${base.drive}/changes/startPageToken`);
      return /** @type {any} */ (await (await call(url)).json()).startPageToken;
    },
    /**
     * What changed in the app folder since `pageToken`: the changed file names
     * and the token to ask from next time.
     */
    async changes(pageToken) {
      const names = new Set();
      let next = pageToken;
      for (;;) {
        const url = new URL(`${base.drive}/changes`);
        url.searchParams.set("pageToken", next);
        url.searchParams.set("spaces", "appDataFolder");
        url.searchParams.set("fields", "nextPageToken,newStartPageToken,changes(fileId,removed,file(name))");
        const body = /** @type {any} */ (await (await call(url)).json());
        const changed = body.changes ?? [];
        for (const change of changed) names.add(change.file?.name ?? change.fileId);
        if (body.newStartPageToken) return { names: [...names], pageToken: body.newStartPageToken };
        next = body.nextPageToken;
      }
    },
  };
}
