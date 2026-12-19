// What sync keeps on this machine's own secret store: the Google sign-in (its
// refresh token), the vault key once this machine has been given it and this
// machine's device key, which are never uploaded, and each Claude account's
// one-year token, which is uploaded only inside the encrypted vault.
//
// In the macOS Keychain where there is one, under services of their own;
// otherwise in one file readable by the user alone (~/.zclaude/sync/secrets.json,
// 0600), which is the same promise the rest of zclaude's file store makes.
// A process the Keychain will not answer (one in an SSH session) asks the keys
// agent in the desktop session instead (keys-agent.js); the secrets never
// leave the Keychain for it.

import { readCredential, removeCredential, writeCredential } from "../credentials/keychain.js";
import { keychainAvailable, readJson, writeJsonAtomic } from "../store.js";
import { syncDir } from "./paths.js";

import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";

/**
 * The Keychain service of a secret: the Google sign-in, the vault key, this
 * machine's device key (its private half never leaves the machine), or a
 * Claude account's one-year token (`token:<profile>`).
 * @param {string} which
 */
export function serviceOf(which) {
  if (which === "google") return "zclaude-sync-google";
  if (which === "vault") return "zclaude-sync-vault";
  if (which === "device") return "zclaude-sync-device";
  if (which.startsWith("token:")) return `zclaude-claude-token-${which.slice("token:".length)}`;
  throw new Error(`No secret named ${which}.`);
}

const fileOf = (env) => join(syncDir(env), "secrets.json");

/**
 * macOS's answer to a Keychain call from a session it will not serve (SSH):
 * errSecInteractionNotAllowed, which a write reports in words and a read only
 * as `security`'s exit status 36 (measured on the mini, 20 Dec 2026).
 */
export const shutOut = (error) =>
  /interaction is not allowed|-25308|security exited 36\b/iu.test(String(error?.message ?? ""));

/**
 * The Keychain call, or, when the Keychain will not answer this session, the
 * same request through the keys agent in the desktop session.
 */
async function orAgent(call, request, env) {
  try {
    return await call();
  } catch (error) {
    if (!shutOut(error)) throw error;
    const { askKeys } = await import("./keys-agent.js");
    return askKeys(request, { env });
  }
}

/**
 * A file whose time says a synced secret changed here. A Claude token lives in
 * the Keychain, which has no modification time a watcher can read, so a write
 * of one touches this and the sync watcher (sync/watch.js) notices.
 */
export const changeMarkPath = (env = process.env) => join(syncDir(env), "changed");

async function markChanged(which, env) {
  if (!which.startsWith("token:")) return;
  await mkdir(syncDir(env), { recursive: true, mode: 0o700 });
  await writeFile(changeMarkPath(env), new Date().toISOString(), { mode: 0o600 });
}

/**
 * A secret, or null.
 * @param {string} which "google", "vault" or "token:<profile>"
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any}} [options]
 */
export async function readSecret(which, { env = process.env, platform = process.platform, security } = {}) {
  if (keychainAvailable(env, platform))
    return orAgent(() => readCredential({ service: serviceOf(which), env, security }), { op: "read", which }, env);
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
    await orAgent(
      () => writeCredential({ service: serviceOf(which), secret: value, env, security }),
      {
        op: "write",
        which,
        value,
      },
      env,
    );
    where = "keychain";
  } else {
    const stored = (await readJson(fileOf(env))) ?? {};
    await writeJsonAtomic(fileOf(env), { ...stored, [which]: value }, { mode: 0o600 });
  }
  await markChanged(which, env);
  return where;
}

/**
 * Forget a secret. A missing one is success.
 * @param {string} which
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any}} [options]
 */
export async function removeSecret(which, { env = process.env, platform = process.platform, security } = {}) {
  if (keychainAvailable(env, platform)) {
    await orAgent(() => removeCredential({ service: serviceOf(which), env, security }), { op: "remove", which }, env);
    await markChanged(which, env);
    return;
  }
  const stored = (await readJson(fileOf(env))) ?? {};
  if (!Object.hasOwn(stored, which)) return;
  await markChanged(which, env);
  const rest = Object.fromEntries(Object.entries(stored).filter(([name]) => name !== which));
  await writeJsonAtomic(fileOf(env), rest, { mode: 0o600 });
}
