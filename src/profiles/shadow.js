// A shadow copy of each profile's last login known to be its own account, put
// back when the profile is found holding another one.
//
// `/login` inside a session cannot be intercepted: Claude Code writes the new
// account straight into the profile's credential store and config file. That
// account then lasts only as long as the session: the next time the profile is
// started (and whenever zclaude checks it), a login that is not the profile's
// account is replaced by the shadow, with a line in the log and on the console.
// A profile is one account for its whole life (owner, 20 Dec 2026).
//
// The shadow is the same snapshot a refused sign-in is rolled back from
// (binding.js snapshotLogin): the Keychain item's text, the credentials file
// and the identity block. It is kept where the login itself is kept: a
// zclaude-* Keychain item on macOS (which the keys agent serves over SSH), a
// 0600 file in ~/.zclaude/shadow elsewhere, beside a credentials file that is
// itself a 0600 file. It is written only while the login matches the
// profile's account, and again whenever that login changes (a refresh rotates
// the token), so what is put back is the newest login of the right account.

import { createHash } from "node:crypto";
import { readFile, rm } from "node:fs/promises";
import { join } from "node:path";

import { zclaudeHome } from "../config.js";
import { bindingFrom, describeIdentity } from "../credentials/identity.js";
import { readCredential, removeCredential, writeCredential } from "../credentials/keychain.js";
import { log } from "../logger.js";
import { keychainAvailable, writeTextAtomic } from "../store.js";
import { restoreLogin, sameBinding, snapshotLogin } from "./binding.js";
import { canonicalConfigDir } from "./paths.js";

/** @typedef {{env?: NodeJS.ProcessEnv, security?: any, platform?: NodeJS.Platform}} Options */

/** Eight hex characters of the profile's directory: a rename keeps its shadow. */
const tag = (record) => createHash("sha256").update(canonicalConfigDir(record.dir)).digest("hex").slice(0, 8);
const service = (record) => `zclaude-shadow-${tag(record)}`;
const file = (record, env) => join(zclaudeHome(env), "shadow", `${tag(record)}.json`);

/** Whether a snapshot's identity is the profile's bound account. */
function isOwn(record, identity) {
  const bound = record.account ?? null;
  return Boolean(bound) && sameBinding(bound, bindingFrom(describeIdentity(identity)));
}

async function readShadow(record, { env, security, platform }) {
  const text = keychainAvailable(env, platform)
    ? await readCredential({ service: service(record), env, security }).catch(() => null)
    : await readFile(file(record, env), "utf8").catch(() => null);
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

async function writeShadow(record, text, { env, security, platform }) {
  if (keychainAvailable(env, platform))
    await writeCredential({ service: service(record), secret: text, env, security });
  else await writeTextAtomic(file(record, env), text, { mode: 0o600 });
}

/**
 * Keep the shadow in step with the profile's login, while that login is the
 * profile's own account: written when it differs from the one kept, left
 * alone when it is the same, never written from another account's login.
 * @param {{name: string, dir: string, account?: object | null, provider?: string}} record
 * @param {Options} [options]
 * @returns {Promise<"saved" | "current" | "skipped">}
 */
export async function keepShadow(record, { env = process.env, security, platform = process.platform } = {}) {
  if (record.provider && record.provider !== "anthropic") return "skipped";
  const snapshot = await snapshotLogin(record, { env, security, platform });
  if (!snapshot.restorable || (!snapshot.credential && !snapshot.fileText) || !isOwn(record, snapshot.identity))
    return "skipped";
  const kept = { credential: snapshot.credential, fileText: snapshot.fileText, identity: snapshot.identity };
  const before = await readShadow(record, { env, security, platform });
  const same =
    before &&
    before.credential === kept.credential &&
    before.fileText === kept.fileText &&
    JSON.stringify(before.identity) === JSON.stringify(kept.identity);
  if (same) return "current";
  await writeShadow(record, JSON.stringify(kept), { env, security, platform });
  log.info("profile", "shadow login kept", { name: record.name });
  return "saved";
}

/**
 * Put the shadow back over a login that is not the profile's account. Only a
 * shadow of the profile's own account is ever written back.
 * @param {{name: string, dir: string, account?: object | null}} record
 * @param {Options} [options]
 * @returns {Promise<{restored: boolean, why: string | null}>}
 */
export async function restoreShadow(record, { env = process.env, security, platform = process.platform } = {}) {
  const kept = await readShadow(record, { env, security, platform });
  if (!kept) return { restored: false, why: "no copy of its own login was kept" };
  if (!isOwn(record, kept.identity)) return { restored: false, why: "the copy kept is not its account's" };
  const current = await snapshotLogin(record, { env, security, platform });
  const restored = await restoreLogin(
    record,
    { ...current, credential: kept.credential, fileText: kept.fileText, identity: kept.identity, restorable: true },
    { env, security },
  );
  return { restored, why: restored ? null : "the copy could not be written back" };
}

/**
 * Delete a profile's shadow, when the profile or its login goes.
 * @param {{name: string, dir: string}} record
 * @param {Options} [options]
 */
export async function forgetShadow(record, { env = process.env, security, platform = process.platform } = {}) {
  if (keychainAvailable(env, platform))
    await removeCredential({ service: service(record), env, security }).catch(() => {});
  await rm(file(record, env), { force: true }).catch(() => {});
}
