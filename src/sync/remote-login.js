// Signing another machine's Claude accounts in from this one.
//
// A Claude login cannot be copied: its refresh token is single-use and
// rotates, so two machines refreshing one login sign each other out. What is
// sent instead is a new login, minted here for the other machine alone: this
// machine runs Claude Code's own OAuth sign-in (its public client, PKCE, a
// localhost callback) in the browser here, where the person's accounts are
// signed in; checks with Anthropic that the login is the profile's own account
// and organisation; and seals it to the target machine's device key in the
// vault folder. Nothing of it is kept here. The target's sync round opens it
// with its device key and installs it as that profile's login, the way Claude
// Code stores one, and from then on only the target refreshes it.

import { createHash, randomBytes } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { join } from "node:path";

import { parseCredential, readCredential, writeCredential } from "../credentials/keychain.js";
import { request } from "../http.js";
import { log } from "../logger.js";
import { claudeCredentialService } from "../profiles/keychain-name.js";
import { registerSecret } from "../redact.js";
import { keychainAvailable } from "../store.js";
import { BETA_HEADER, OAUTH_CLIENT_ID, TOKEN_URL } from "../usage/anthropic.js";
import { open, openFromDevice, seal, sealToDevice } from "./crypto.js";

/** Claude Code's authorize endpoint for a Claude subscription (its binary's CLAUDE_AI_AUTHORIZE_URL). */
export const AUTHORIZE_URL = "https://claude.com/cai/oauth/authorize";
/** Whose a token is: the account and the organisation, as `zclaude` binds a profile to them. */
const PROFILE_URL = "https://api.anthropic.com/api/oauth/profile";
/** What Claude Code asks for when it signs in; the scopes a live login on this machine carries. */
export const SCOPES = Object.freeze([
  "user:profile",
  "user:inference",
  "user:sessions:claude_code",
  "user:mcp_servers",
  "user:file_upload",
  "user:plugins",
  "user:privacy_consents:write",
]);
/** How long the browser has for one account's consent. */
const CONSENT_TIMEOUT_MS = 5 * 60_000;
/** A login minted and not installed is deleted after this: it should not wait in the vault for ever. */
export const LOGIN_TTL_MS = 24 * 60 * 60_000;
/** Vault files carrying a login for a machine. */
const LOGIN_PREFIX = "login-";
export const loginName = (machine, profile) => `${LOGIN_PREFIX}${machine}-${profile}.json`;

const base64url = (bytes) => Buffer.from(bytes).toString("base64url");

/** The login was minted for an account other than the profile's. */
export class WrongAccount extends Error {
  constructor(got, want) {
    super(`this login is ${got}, not ${want}`);
    this.name = "WrongAccount";
    this.got = got;
    this.want = want;
  }
}

/** The page the browser lands on after the consent. */
function callbackPage(ok, what) {
  const text = ok
    ? `<h1>Signed in</h1><p>${what}</p><p class="quiet">You can close this tab.</p>`
    : `<h1>Not signed in</h1><p>${what}</p>`;
  return `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><title>zclaude</title><style>
:root{color-scheme:light dark}body{margin:0;min-height:100vh;display:grid;place-items:center;font:16px/1.5 system-ui,sans-serif;background:Canvas;color:CanvasText}
main{max-width:32em;padding:2em 2.25em;border:1px solid color-mix(in srgb,CanvasText 15%,transparent);border-radius:12px;box-shadow:0 8px 30px rgb(0 0 0/.12)}
h1{font-size:1.4em;margin:0 0 .4em}.quiet{opacity:.6;font-size:.9em;margin-bottom:0}</style><main>${text}</main>`;
}

const escape = (value) => String(value ?? "").replaceAll(/[<>&"]/gu, "");

/**
 * Listen on localhost for the browser's return. Claude Code's client accepts
 * `http://localhost:<port>/callback` on any port; the browser may reach
 * `localhost` over IPv4 or IPv6, so both are listened on where they exist.
 * @returns {Promise<{port: number, code: Promise<string>, close: () => void}>}
 */
async function listen({ state, timeoutMs, done }) {
  /** @type {{resolve: (value: string) => void, reject: (error: Error) => void}} */
  let settle = { resolve: () => {}, reject: () => {} };
  // Not Promise.withResolvers: zclaude runs on Node 20, which lacks it.
  const code = new Promise((resolve, reject) => {
    settle = { resolve, reject };
  });
  const answer = (value) => settle.resolve(value);
  const fail = (error) => settle.reject(error);
  const handler = (req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    if (url.pathname !== "/callback") {
      res.writeHead(404).end();
      return;
    }
    if (url.searchParams.get("state") !== state) {
      res.writeHead(400, { "content-type": "text/html; charset=utf-8" });
      res.end(callbackPage(false, "This page was not the answer zclaude asked for. Start again from zclaude."));
      return;
    }
    const error = url.searchParams.get("error");
    const given = url.searchParams.get("code");
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    if (error || !given) {
      res.end(callbackPage(false, `Claude answered: ${escape(error ?? "no code")}. Go back to zclaude.`));
      fail(new Error(`the sign-in was not completed (${error ?? "no code"})`));
      return;
    }
    res.end(callbackPage(true, escape(done)));
    answer(given);
  };
  const servers = [createServer(handler)];
  const port = await new Promise((resolve, reject) => {
    servers[0].once("error", reject);
    servers[0].listen(0, "127.0.0.1", () =>
      resolve(/** @type {import("node:net").AddressInfo} */ (servers[0].address()).port),
    );
  });
  // IPv6 loopback on the same port, where this machine has one; without it a
  // browser that resolves localhost to ::1 first still falls back to IPv4.
  const six = createServer(handler);
  six.once("error", () => {});
  six.listen(port, "::1");
  servers.push(six);
  const timer = setTimeout(() => fail(new Error("the browser did not come back in time")), timeoutMs);
  timer.unref?.();
  const close = () => {
    clearTimeout(timer);
    for (const server of servers) server.close();
  };
  return { port, code, close };
}

/**
 * Claude Code's subscription type for a profile answer: what the credential
 * blob it writes carries, which zclaude's ranking reads.
 */
function subscriptionOf(profile) {
  const kind = String(profile?.organization?.organization_type ?? "");
  if (kind.includes("enterprise")) return "enterprise";
  if (kind.includes("team")) return "team";
  if (profile?.account?.has_claude_max) return "max";
  if (profile?.account?.has_claude_pro) return "pro";
  return null;
}

/**
 * Whose an access token is.
 * @param {string} accessToken
 * @param {{fetchImpl?: typeof fetch}} [options]
 * @returns {Promise<{accountUuid: string, organizationUuid: string, email: string | null, organization: string | null, raw: object}>}
 */
async function tokenOwner(accessToken, { fetchImpl } = {}) {
  const response = await request({
    url: PROFILE_URL,
    headers: { Authorization: `Bearer ${accessToken}`, "anthropic-beta": BETA_HEADER },
    timeoutMs: 10_000,
    fetchImpl,
  });
  if (!response.ok) throw new Error(`Anthropic would not say whose the new login is (HTTP ${response.status})`);
  const body = response.json ?? {};
  return {
    accountUuid: body.account?.uuid ?? "",
    organizationUuid: body.organization?.uuid ?? "",
    email: body.account?.email ?? null,
    organization: body.organization?.name ?? null,
    raw: body,
  };
}

/**
 * Mint a new Claude login in this machine's browser.
 *
 * `hint` pre-fills the account's address on Claude's page (`login_hint`);
 * `openUrl` opens the page and `onUrl` hears it, for a person who keeps that
 * account in another browser. `done` is what the browser's page says after.
 * @param {{hint?: string | null, openUrl?: (url: string) => unknown, onUrl?: (url: string) => void, done?: string, fetchImpl?: typeof fetch, timeoutMs?: number, now?: () => number}} options
 * @returns {Promise<{blob: object, owner: {accountUuid: string, organizationUuid: string, email: string | null, organization: string | null}}>}
 */
export async function mintLogin({
  hint = null,
  openUrl = () => {},
  onUrl = () => {},
  done = "Go back to zclaude.",
  fetchImpl,
  timeoutMs = CONSENT_TIMEOUT_MS,
  now = Date.now,
} = {}) {
  const verifier = base64url(randomBytes(32));
  const challenge = base64url(createHash("sha256").update(verifier).digest());
  const state = base64url(randomBytes(24));
  const listener = await listen({ state, timeoutMs, done });
  try {
    const redirectUri = `http://localhost:${listener.port}/callback`;
    const url = new URL(AUTHORIZE_URL);
    url.search = new URLSearchParams({
      code: "true",
      client_id: OAUTH_CLIENT_ID,
      response_type: "code",
      redirect_uri: redirectUri,
      scope: SCOPES.join(" "),
      code_challenge: challenge,
      code_challenge_method: "S256",
      state,
      ...(hint && { login_hint: hint }),
    }).toString();
    onUrl(url.href);
    await openUrl(url.href);
    const code = await listener.code;
    registerSecret(code);
    const response = await request({
      method: "POST",
      url: TOKEN_URL,
      body: {
        grant_type: "authorization_code",
        code,
        redirect_uri: redirectUri,
        client_id: OAUTH_CLIENT_ID,
        code_verifier: verifier,
        state,
      },
      timeoutMs: 15_000,
      fetchImpl,
    });
    const grant = response.json ?? {};
    if (!response.ok || typeof grant.access_token !== "string" || typeof grant.refresh_token !== "string")
      throw new Error(`Claude would not exchange the sign-in for a login (HTTP ${response.status})`);
    registerSecret(grant.access_token);
    registerSecret(grant.refresh_token);
    const owner = await tokenOwner(grant.access_token, { fetchImpl });
    const blob = {
      claudeAiOauth: {
        accessToken: grant.access_token,
        refreshToken: grant.refresh_token,
        expiresAt: now() + (Number(grant.expires_in) || 3600) * 1000,
        scopes: typeof grant.scope === "string" ? grant.scope.split(" ").filter(Boolean) : [...SCOPES],
        subscriptionType: subscriptionOf(owner.raw),
        rateLimitTier: owner.raw.organization?.rate_limit_tier ?? null,
      },
    };
    log.info("sync", "login minted for another machine", { account: owner.accountUuid, org: owner.organizationUuid });
    return {
      blob,
      owner: {
        accountUuid: owner.accountUuid,
        organizationUuid: owner.organizationUuid,
        email: owner.email,
        organization: owner.organization,
      },
    };
  } finally {
    listener.close();
  }
}

/**
 * Refuse a login that is not the profile's account: both uuids, because one
 * address holds a company seat and a personal plan that differ only in the
 * organisation (profile-is-an-account).
 * @param {{accountUuid: string, organizationUuid: string, email?: string | null, organization?: string | null}} owner
 * @param {{account?: {accountUuid?: string, organizationUuid?: string, email?: string, organization?: string} | null, name: string}} record
 */
export function checkOwner(owner, record) {
  const want = record.account;
  const unbound = !want?.accountUuid || !want?.organizationUuid;
  if (unbound || (owner.accountUuid === want.accountUuid && owner.organizationUuid === want.organizationUuid)) return;
  const said = (one) => [one?.email, one?.organization].filter(Boolean).join(" · ") || "another account";
  throw new WrongAccount(said(owner), `${record.name}'s (${said(want)})`);
}

/**
 * A login sealed to one machine: a random key sealed to its device key, and
 * the login encrypted under that key, both bound to the file's name.
 * @returns {{name: string, text: string}}
 */
export function sealLogin({ blob, machine, publicKey, profile, from, replace = false, now = Date.now() }) {
  const name = loginName(machine, profile);
  const key = randomBytes(32);
  const body = {
    v: 1,
    machine,
    profile,
    from,
    replace,
    at: now,
    expiresAt: now + LOGIN_TTL_MS,
    key: sealToDevice(key, publicKey, name),
    login: seal(key, JSON.stringify(blob), name),
  };
  return { name, text: JSON.stringify(body) };
}

/**
 * Open a sealed login with this machine's device key.
 * @returns {object} the credential blob
 */
export function openLogin(name, body, device) {
  const key = openFromDevice(body.key, device.privateKey, device.publicKey, name);
  return JSON.parse(open(key, body.login, name).toString("utf8"));
}

/**
 * Send a login to a machine through the vault folder, replacing one waiting
 * for the same machine and profile.
 */
export async function sendLogin(drive, sealed, files = null) {
  const listed = files ?? (await drive.list());
  const waiting = listed.find((file) => file.name === sealed.name);
  if (waiting) await drive.update(waiting.id, sealed.text);
  else await drive.create(sealed.name, sealed.text);
}

/**
 * On the target, in every sync round: install each login sealed to this
 * machine, and remove what is installed, refused or expired. A login for a
 * profile that has not arrived here yet waits for the round that brings it.
 * @param {object} drive
 * @param {{files: Array<{id: string, name: string}>, machine: string, device: {publicKey: string, privateKey: string}, now: number, getRecord: (name: string) => Promise<object | null>, install: (record: object, blob: object, options: {replace: boolean}) => Promise<string>}} options
 * @returns {Promise<{installed: string[], kept: string[], failed: Array<{profile: string, why: string}>}>}
 */
export async function receiveLogins(drive, { files, machine, device, now, getRecord, install }) {
  const out = { installed: [], kept: [], failed: [] };
  const logins = files.filter((one) => one.name.startsWith(LOGIN_PREFIX));
  for (const file of logins) {
    const body = await drive
      .read(file.id)
      .then((text) => JSON.parse(text))
      .catch(() => null);
    if (!body || body.expiresAt < now) {
      // Any machine clears an expired or unreadable one: a login should not wait in the vault.
      await drive.remove(file.id).catch(() => {});
      continue;
    }
    if (body.machine !== machine) continue;
    let blob;
    try {
      blob = openLogin(file.name, body, device);
    } catch (error) {
      out.failed.push({ profile: body.profile, why: `it could not be opened here (${error.message})` });
      await drive.remove(file.id).catch(() => {});
      continue;
    }
    const record = await getRecord(body.profile);
    if (!record) continue;
    const result = await install(record, blob, { replace: body.replace === true }).catch((error) => {
      out.failed.push({ profile: body.profile, why: error.message });
      return "failed";
    });
    if (result === "installed") out.installed.push(body.profile);
    else if (result === "own-login") out.kept.push(body.profile);
    await drive.remove(file.id).catch(() => {});
  }
  return out;
}

/**
 * Write a login as a profile's own, in the store Claude Code reads it from
 * (the Keychain item named for the profile's directory, or its credentials
 * file). A working login the profile already holds (one with time left) is kept
 * unless `replace`. The login is never handed over in CLAUDE_CODE_OAUTH_TOKEN,
 * with which Claude Code has deleted the default login's Keychain item on exit
 * (anthropics/claude-code#37512); contract.test.js holds that line.
 * @param {{name: string, dir: string, credentialService?: string}} record
 * @param {object} blob a credential blob, `{claudeAiOauth: {...}}`
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any, now?: number, replace?: boolean}} [options]
 * @returns {Promise<"installed" | "own-login">}
 */
export async function writeProfileLogin(
  record,
  blob,
  { env = process.env, platform = process.platform, security, now = Date.now(), replace = false } = {},
) {
  const text = JSON.stringify(blob);
  const keep = (current) => !replace && current && Number(current.claudeAiOauth?.expiresAt ?? 0) > now;
  if (keychainAvailable(env, platform)) {
    const service = record.credentialService ?? claudeCredentialService(record.dir);
    if (keep(parseCredential(await readCredential({ service, env, security })))) return "own-login";
    await writeCredential({ service, secret: text, env, security });
  } else {
    const path = join(record.dir, ".credentials.json");
    if (keep(parseCredential(await readFile(path, "utf8").catch(() => null)))) return "own-login";
    await mkdir(record.dir, { recursive: true, mode: 0o700 });
    await writeFile(path, `${text}\n`, { mode: 0o600 });
  }
  return "installed";
}
