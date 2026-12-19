// A Claude account's synced one-year token, and how a machine uses it.
//
// A machine that received a Claude profile through sync has no login for it,
// so the token (`claude setup-token`, made where the account was added and
// carried inside the vault) is installed as that profile's own login: written
// into the profile's credential item, where Claude Code, the router and the
// usage lookup all read a login, with no environment variable involved. Setting
// CLAUDE_CODE_OAUTH_TOKEN instead is what zclaude never does: Claude Code has
// deleted the default login's Keychain item on exit with it set
// (anthropics/claude-code#37512), and contract.test.js holds that line.
//
// A profile with a login of its own here keeps it: a real login is never
// replaced, only an earlier synced token is. The installed login has no refresh
// token; it is fresh for its year, and `zclaude sync status` names the accounts
// whose token is missing or ends within 30 days (`zclaude sync token`).

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

import { parseCredential, readCredential, writeCredential } from "../credentials/keychain.js";
import { log } from "../logger.js";
import { claudeCredentialService } from "../profiles/keychain-name.js";
import { keychainAvailable } from "../store.js";
import { readSecret } from "./secrets.js";

/** How long a setup token lasts, when the stored one does not say. */
const TOKEN_LIFE_MS = 365 * 86_400_000;
/** The scope a setup token carries: model requests only. */
const SETUP_TOKEN_SCOPES = Object.freeze(["user:inference"]);
/** How long before a token's year ends `sync status` starts saying so. */
export const TOKEN_WARNING_MS = 30 * 86_400_000;

/**
 * Claude accounts with no synced token and those whose token ends within
 * TOKEN_WARNING_MS, over the keys of one view of the synced state.
 * @param {Map<string, unknown>} keys
 * @param {number} now
 * @returns {{missing: string[], expiring: string[]}}
 */
export function tokenGaps(keys, now = Date.now()) {
  const missing = [];
  const expiring = [];
  for (const [key, profile] of keys) {
    const record = profile && typeof profile === "object" ? /** @type {any} */ (profile) : {};
    if (!key.startsWith("profile/") || record.provider !== "anthropic") continue;
    const name = key.slice("profile/".length);
    const stored = keys.get(`secret/${name}`);
    if (!stored) {
      missing.push(name);
      continue;
    }
    const ends = Date.parse(/** @type {any} */ (stored).expiresAt ?? "");
    if (Number.isFinite(ends) && ends - now < TOKEN_WARNING_MS) expiring.push(name);
  }
  return { missing, expiring };
}

/**
 * The profile's synced token when it has one that has not expired, else null.
 * @param {string} name
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any, now?: number}} [options]
 * @returns {Promise<{token: string, expiresAt: string | null} | null>}
 */
export async function syncedToken(
  name,
  { env = process.env, platform = process.platform, security, now = Date.now() } = {},
) {
  const stored = await readSecret(`token:${name}`, { env, platform, security }).catch(() => null);
  if (!stored) return null;
  try {
    const parsed = JSON.parse(stored);
    if (typeof parsed.token !== "string" || !parsed.token) return null;
    const expires = Date.parse(parsed.expiresAt ?? "");
    if (Number.isFinite(expires) && expires <= now) return null;
    return { token: parsed.token, expiresAt: parsed.expiresAt ?? null };
  } catch {
    return null;
  }
}

/** A login this module installed: a setup token with no refresh token, marked as ours. */
export function isSyncedLogin(blob) {
  return blob?.zclaudeSynced === true && !blob.claudeAiOauth?.refreshToken;
}

/** The credential blob for a setup token, in the shape Claude Code reads a login in. */
export function loginBlob(token, expiresAt, now = Date.now()) {
  const expires = Date.parse(expiresAt ?? "");
  return {
    claudeAiOauth: {
      accessToken: token,
      refreshToken: "",
      expiresAt: Number.isFinite(expires) ? expires : now + TOKEN_LIFE_MS,
      scopes: [...SETUP_TOKEN_SCOPES],
      subscriptionType: null,
    },
    zclaudeSynced: true,
  };
}

/**
 * Write a login as a profile's own, in the store Claude Code reads it from
 * (the Keychain item named for the profile's directory, or its credentials
 * file). A working login the profile already holds is kept unless `replace`:
 * one with time left that is not a synced token.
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
  const keep = (current) =>
    !replace && current && !isSyncedLogin(current) && Number(current.claudeAiOauth?.expiresAt ?? 0) > now;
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

/**
 * Install the profile's synced token as its login, unless it has a real login
 * of its own here.
 * @param {{name: string, dir: string, provider: string, credentialService?: string}} record
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any, now?: number}} [options]
 * @returns {Promise<"installed" | "own-login" | "no-token" | "not-claude">}
 */
export async function installSyncedLogin(
  record,
  { env = process.env, platform = process.platform, security, now = Date.now() } = {},
) {
  if (record?.provider !== "anthropic" || !record.dir) return "not-claude";
  const synced = await syncedToken(record.name, { env, platform, security, now });
  if (!synced) return "no-token";
  // A setup token never replaces a real login, whatever time that login has left.
  const current = await readProfileLogin(record, { env, platform, security });
  if (current && !isSyncedLogin(current)) return "own-login";
  const result = await writeProfileLogin(record, loginBlob(synced.token, synced.expiresAt, now), {
    env,
    platform,
    security,
    now,
    replace: true,
  });
  log.info("sync", "synced token installed as the profile's login", { profile: record.name });
  return result;
}

/** The login a profile holds now, from the store Claude Code reads, or null. */
async function readProfileLogin(record, { env, platform, security }) {
  if (keychainAvailable(env, platform)) {
    const service = record.credentialService ?? claudeCredentialService(record.dir);
    return parseCredential(await readCredential({ service, env, security }));
  }
  return parseCredential(await readFile(join(record.dir, ".credentials.json"), "utf8").catch(() => null));
}
