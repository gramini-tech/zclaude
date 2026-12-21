// What sync keeps on this machine's own secret store: the Google sign-in (its
// refresh token), the vault key once this machine has been given it and this
// machine's device key, none of which is ever uploaded.
//
// In the macOS Keychain where there is one, under services of their own;
// otherwise in one file readable by the user alone (~/.zclaude/sync/secrets.json,
// 0600), which is the same promise the rest of zclaude's file store makes.
// A process the Keychain will not answer (one in an SSH session) is served by
// the keys agent in the desktop session (credentials/keychain.js, keys-agent.js).

import { readCredential, removeCredential, writeCredential } from "../credentials/keychain.js";
import { keychainAvailable, readJson, writeJsonAtomic } from "../store.js";
import { syncDir } from "./paths.js";

import { join } from "node:path";

/**
 * The Keychain service of a secret: the Google sign-in, the vault key, this
 * machine's device key (its private half never leaves the machine).
 * @param {string} which
 */
export function serviceOf(which) {
  if (which === "google") return "zclaude-sync-google";
  if (which === "vault") return "zclaude-sync-vault";
  if (which === "device") return "zclaude-sync-device";
  throw new Error(`No secret named ${which}.`);
}

const fileOf = (env) => join(syncDir(env), "secrets.json");

/**
 * A secret, or null.
 * @param {string} which "google", "vault" or "device"
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any}} [options]
 */
export async function readSecret(which, { env = process.env, platform = process.platform, security } = {}) {
  if (keychainAvailable(env, platform)) return readCredential({ service: serviceOf(which), env, security });
  const stored = (await readJson(fileOf(env))) ?? {};
  return typeof stored[which] === "string" ? stored[which] : null;
}

/**
 * Store a secret, replacing any earlier one.
 * @param {string} which
 * @param {string} value
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any}} [options]
 */
export async function writeSecret(which, value, { env = process.env, platform = process.platform, security } = {}) {
  let where = "file";
  if (keychainAvailable(env, platform)) {
    await writeCredential({ service: serviceOf(which), secret: value, env, security });
    where = "keychain";
  } else {
    const stored = (await readJson(fileOf(env))) ?? {};
    await writeJsonAtomic(fileOf(env), { ...stored, [which]: value }, { mode: 0o600 });
  }
  return where;
}

/**
 * Forget a secret. A missing one is success.
 * @param {string} which
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any}} [options]
 */
export async function removeSecret(which, { env = process.env, platform = process.platform, security } = {}) {
  if (keychainAvailable(env, platform)) {
    await removeCredential({ service: serviceOf(which), env, security });
    return;
  }
  const stored = (await readJson(fileOf(env))) ?? {};
  if (!Object.hasOwn(stored, which)) return;
  const rest = Object.fromEntries(Object.entries(stored).filter(([name]) => name !== which));
  await writeJsonAtomic(fileOf(env), rest, { mode: 0o600 });
}
