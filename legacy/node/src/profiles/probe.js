// Is a profile signed in, and as whom?
//
// One read per profile answers it: the identity from the profile's Claude
// config file (written on login), and the credential itself, read once from
// the Keychain item so the same read also says where the login lives and hands
// the token to whatever needs it next (usage, ranking). `claude auth status`
// is asked only when a caller wants Claude Code's own word for it.
//
// A probe that cannot tell reports "unknown". It never reports "signed out" on
// a failure, because a locked Keychain looks exactly like a missing item.

import { execFile } from "node:child_process";
import { stat } from "node:fs/promises";

import { readCredential, removeCredential } from "../credentials/keychain.js";
import { configFileIn, describeIdentity, readIdentityBlock } from "../credentials/identity.js";
import { log } from "../logger.js";
import { keychainAvailable, loadCredential } from "../store.js";
import { claudeCredentialService, credentialFilePath } from "./keychain-name.js";
import { canonicalConfigDir } from "./paths.js";

/** @typedef {{platform?: NodeJS.Platform, env?: NodeJS.ProcessEnv, security?: import("../credentials/keychain.js").SecurityRunner}} ProbeOptions */

/** Identity Claude Code recorded for a config directory, or null. */
export async function readIdentity(configDir) {
  const block = await readIdentityBlock(configFileIn(canonicalConfigDir(configDir))).catch(() => null);
  return describeIdentity(block);
}

/** How a signed-in account reads in a list: the address, and the organisation when it says something. */
function organizationLabel(email, organization) {
  if (!organization) return null;
  return organization === `${email}'s Organization` ? "personal" : organization;
}

/**
 * How a signed-in account reads in a list. Two profiles can share one login
 * and still be two accounts to bill: a company seat and a personal
 * subscription on the same email are different organizations with different
 * usage pools, so the organization belongs in the identity rather than in a
 * detail view nobody opens.
 * @param {{email?: string | null, organization?: string | null} | null} identity
 */
export function accountLabel(identity) {
  if (!identity?.email) return null;
  const organization = organizationLabel(identity.email, identity.organization);
  return organization ? `${identity.email} · ${organization}` : identity.email;
}

/**
 * A Claude login's credential, read once: where it lives and what it holds.
 *
 * `where` is "keychain", "file", "none" or "unknown". A plaintext file is
 * worth surfacing, so it is reported distinctly. "unknown" means the Keychain
 * would not answer: the item may well be there. `service` names the item when
 * the directory does not: the default login's is the bare
 * `Claude Code-credentials`, never one derived from `~/.claude`.
 * @param {string} configDir
 * @param {ProbeOptions & {service?: string}} [options]
 * @returns {Promise<{where: "keychain" | "file" | "none" | "unknown", secret: string | null}>}
 */
export async function readLogin(configDir, { platform = process.platform, env = process.env, security, service } = {}) {
  const file = credentialFilePath(configDir);
  const onDisk = await stat(file)
    .then(() => true)
    .catch(() => false);
  if (platform !== "darwin") return { where: onDisk ? "file" : "none", secret: null };
  let secret;
  try {
    secret = await readCredential({
      service: service ?? claudeCredentialService(configDir),
      env,
      ...(security && { security }),
    });
  } catch {
    return { where: "unknown", secret: null };
  }
  if (secret) return { where: "keychain", secret };
  return { where: onDisk ? "file" : "none", secret: null };
}

/**
 * Everything one read of a profile says about its login.
 *
 * A Z.ai profile is a key, not an account: its `identity` is null whatever
 * Anthropic login its directory happens to hold, and `key` is its stored key.
 * A local model server has no login at all.
 *
 * `secret` is the credential's text and never leaves the process: callers pass
 * it on to the usage layer and print nothing of it.
 *
 * @param {{name?: string, dir: string, provider?: string, network?: string}} profile
 * @param {ProbeOptions} [options]
 * @returns {Promise<{signedIn: boolean | "unknown" | null, identity: object | null, credential: string, service: string | null, secret?: string | null, key?: object | null}>}
 */
export async function probeProfile(profile, options = {}) {
  const provider = profile.provider ?? "anthropic";
  if (provider === "vllm") return { signedIn: null, identity: null, credential: "none", service: null };
  const dir = canonicalConfigDir(profile.dir);
  const service = claudeCredentialService(dir);
  if (provider === "zai") {
    const key = await loadCredential({ ...options, profile: profile.name });
    return { signedIn: Boolean(key), identity: null, credential: key ? key.source : "none", service: null, key };
  }
  const [block, login] = await Promise.all([
    readIdentityBlock(configFileIn(dir)).catch(() => null),
    readLogin(dir, options),
  ]);
  /** @type {boolean | "unknown"} */
  const signedIn = login.where === "unknown" ? "unknown" : login.where !== "none";
  const result = {
    signedIn,
    identity: describeIdentity(block),
    credential: login.where,
    service,
    secret: login.secret,
  };
  log.debug("profile", "probe", { name: profile.name, signedIn, credential: login.where });
  return result;
}

/**
 * Remove the Keychain item Claude Code created for a config directory. Used
 * when a profile is deleted, so its login does not outlive it. Returns whether
 * anything was removed; a missing item is not an error, and a Keychain that
 * refuses answers with what was removed before it refused.
 * @param {string} configDir
 * @param {ProbeOptions} [options]
 */
export async function forgetCredential(configDir, options = {}) {
  const { platform = process.platform, env = process.env, security } = options;
  // The Keychain is the user's, whatever HOME says: ZCLAUDE_NO_KEYCHAIN keeps
  // a run under a scratch home (a test, the installer's checks) off it, as it
  // does for every other Keychain call (store.js keychainAvailable).
  if (!keychainAvailable(env, platform)) return false;
  const item = { service: claudeCredentialService(configDir), env, ...(security && { security }) };
  let removed = false;
  // One item per account is the rule; an item can be there more than once only
  // if something else added it, so every copy goes.
  for (let attempt = 0; attempt < 10; attempt += 1) {
    const gone = await removeCredential(item).catch(() => false);
    if (!gone) break;
    removed = true;
  }
  log.info("profile", "credential item removed", { service: item.service, removed });
  return removed;
}

/**
 * Authoritative but slower: ask Claude Code itself. Used by `profile show`,
 * never on the launch path.
 * @param {string} configDir
 * @param {{bin: string, env?: NodeJS.ProcessEnv, timeoutMs?: number, execFileImpl?: Function}} options
 */
export function authStatus(configDir, { bin, env = process.env, timeoutMs = 20_000, execFileImpl = execFile }) {
  return new Promise((resolve) => {
    execFileImpl(
      bin,
      ["auth", "status", "--json"],
      { env: { ...env, CLAUDE_CONFIG_DIR: canonicalConfigDir(configDir) }, timeout: timeoutMs, windowsHide: true },
      (error, stdout) => {
        if (error) {
          resolve(null);
          return;
        }
        try {
          resolve(JSON.parse(String(stdout)));
        } catch {
          resolve(null);
        }
      },
    );
  });
}
