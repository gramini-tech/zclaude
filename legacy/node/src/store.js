// Z.ai keys, one per Z.ai profile, and zclaude's small state file.
//
// macOS: login Keychain through the `security` CLI (service "zclaude", account
// "zai:<profile>", credentials/keychain.js), with the secret passed over stdin
// so it never shows up in `ps`. Elsewhere, or when the Keychain is unavailable:
// a 0600 JSON file in the profile's own directory.

import { chmod, mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { basename, dirname, join } from "node:path";

import { flag, zclaudeHome } from "./config.js";
import { profileRoot } from "./profiles/paths.js";
import { getRegistered } from "./profiles/registry.js";
import { readCredential, removeCredential, runSecurity, writeCredential } from "./credentials/keychain.js";
import { log } from "./logger.js";
import { registerSecret } from "./redact.js";
import { debug, warn } from "./ui/log.js";

export function storePaths(env = process.env) {
  const home = zclaudeHome(env);
  return {
    home,
    stateFile: join(home, "state.json"),
  };
}

export async function ensureHome(env = process.env) {
  const { home } = storePaths(env);
  await mkdir(home, { recursive: true, mode: 0o700 });
  try {
    await chmod(home, 0o700);
  } catch {
    // Windows or unusual filesystems: best effort only.
  }
  return home;
}

// ---------------------------------------------------------------- utilities

export function keychainAvailable(env = process.env, platform = process.platform) {
  return platform === "darwin" && !flag(env, "ZCLAUDE_NO_KEYCHAIN");
}

function requireName(profile) {
  if (typeof profile !== "string" || !profile) throw new Error("A Z.ai key belongs to a named profile.");
  return profile;
}

/**
 * Where a profile's Z.ai key lives: its files in the profile's own directory,
 * and its Keychain item under that directory's name. Both hang off the
 * directory, which is fixed when the profile is created, so renaming a profile
 * moves nothing.
 */
async function keyHome(profile, env = process.env) {
  const record = await getRegistered(requireName(profile), env);
  const root = record ? dirname(record.dir) : profileRoot(profile, env);
  return {
    account: `zai:${basename(root)}`,
    credentialsFile: join(root, "zai-credentials.json"),
    profileFile: join(root, "zai-profile.json"),
  };
}

/** The Keychain item a profile's Z.ai key is, named by the account. */
const KEY_ITEM = Object.freeze({ service: "zclaude" });

/** The one Keychain item an account has, removed; 1 when there was one. */
async function keychainDelete(account, env, security) {
  return (await removeCredential({ ...KEY_ITEM, account, env, security })) ? 1 : 0;
}

// --------------------------------------------------------------- json files

export async function readJson(path) {
  try {
    return JSON.parse(await readFile(path, "utf8"));
  } catch (error) {
    if (error?.code === "ENOENT") return null;
    warn(`Ignoring unreadable file ${path}: ${error.message}`);
    return null;
  }
}

/**
 * Write a file whole or not at all (a temporary file renamed over the target),
 * making the target's directory first: every caller writes into a directory of
 * zclaude's own that a fresh machine does not have yet, and three sync paths
 * once failed with ENOENT on a new machine for want of it. The one atomic
 * writer: nothing else writes a temp file and renames it.
 * @param {string} path
 * @param {string} text
 * @param {{mode?: number}} [options]
 */
export async function writeTextAtomic(path, text, { mode = 0o600 } = {}) {
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  const tmp = `${path}.${process.pid}.tmp`;
  await writeFile(tmp, text, { mode });
  try {
    await chmod(tmp, mode);
  } catch {
    // best effort on platforms without POSIX modes
  }
  await rename(tmp, path);
}

/** JSON, pretty and newline-terminated, through the one atomic writer. */
export async function writeJsonAtomic(path, value, options) {
  await writeTextAtomic(path, `${JSON.stringify(value, null, 2)}\n`, options);
}

export async function readState(env = process.env) {
  return (await readJson(storePaths(env).stateFile)) ?? {};
}

export async function writeState(patch, env = process.env) {
  await ensureHome(env);
  const current = await readState(env);
  await writeJsonAtomic(storePaths(env).stateFile, { ...current, ...patch });
}

/**
 * The Keychain half of a lookup, where macOS keeps the key. A Keychain that
 * cannot be read (locked, no user session) is an error said as one: the key is
 * never looked for in a file it was never written to.
 */
async function keychainSecret(account, env, security) {
  const secret = await readCredential({ ...KEY_ITEM, account, env, security });
  if (!secret) log.debug("store", "no keychain item", { ...KEY_ITEM, account });
  return secret;
}

/** The file half of a lookup: where the key lives off macOS. */
async function fileCredential(file, meta) {
  const record = await readJson(file);
  const apiKey = typeof record?.apiKey === "string" ? record.apiKey.trim() : "";
  if (!apiKey) {
    log.debug("store", "no stored credential", { file });
    return null;
  }
  registerSecret(apiKey);
  log.info("store", "credential loaded", { source: "file", email: record.email || null });
  return {
    apiKey,
    source: "file",
    email: record.email ?? meta.email,
    userId: record.userId ?? meta.userId,
    keyName: record.keyName ?? meta.keyName,
  };
}

// ------------------------------------------------------------- public API

/**
 * A key handed in through the environment for a sign-in without a terminal:
 * `ZAI_API_KEY=... zclaude account add glm --provider zai`. It is stored under
 * that profile; nothing reads it at launch, because a variable cannot say which
 * profile it belongs to.
 * @param {NodeJS.ProcessEnv} env
 */
export function explicitZaiKey(env) {
  return typeof env.ZAI_API_KEY === "string" && env.ZAI_API_KEY.trim() ? env.ZAI_API_KEY.trim() : "";
}

/**
 * A profile's stored key: { apiKey, source, email, userId, keyName } or null.
 * `source` is "keychain" or "file".
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: typeof runSecurity, profile: string}} options
 */
export async function loadCredential({
  env = process.env,
  platform = process.platform,
  security = runSecurity,
  profile: profileName,
}) {
  const paths = await keyHome(profileName, env);
  const profile = (await readJson(paths.profileFile)) ?? {};
  const meta = { email: profile.email ?? "", userId: profile.userId ?? "", keyName: profile.keyName ?? "" };
  if (!keychainAvailable(env, platform)) return fileCredential(paths.credentialsFile, meta);
  const secret = await keychainSecret(paths.account, env, security);
  if (!secret) return null;
  registerSecret(secret);
  log.info("store", "credential loaded", { source: "keychain", email: meta.email || null });
  return { apiKey: secret, source: "keychain", ...meta };
}

/** Persist a credential. Returns { location } = "keychain" | "file". */
export async function saveCredential(
  { apiKey, email = "", userId = "", keyName = "", source = "oauth" },
  { env = process.env, platform = process.platform, security = runSecurity, profile },
) {
  if (!apiKey) throw new Error("saveCredential: apiKey is required");
  registerSecret(apiKey);
  await ensureHome(env);
  const paths = await keyHome(profile, env);
  // macOS keeps the key in the Keychain and nowhere else: a Keychain that
  // refuses the write fails the save rather than putting the key on disk.
  const location = keychainAvailable(env, platform) ? "keychain" : "file";
  if (location === "keychain") {
    await keychainDelete(paths.account, env, security);
    await writeCredential({ ...KEY_ITEM, account: paths.account, secret: apiKey, env, security });
  } else {
    await writeJsonAtomic(paths.credentialsFile, {
      version: 1,
      apiKey,
      email,
      userId,
      keyName,
      createdAt: new Date().toISOString(),
    });
  }
  await writeJsonAtomic(
    paths.profileFile,
    {
      version: 1,
      email,
      userId,
      keyName,
      source,
      location,
      createdAt: new Date().toISOString(),
    },
    { mode: 0o600 },
  );
  debug(`Credential saved to ${location}`);
  log.info("store", "credential saved", { location, source, email: email || null, keyName: keyName || null });
  return { location };
}

/** Remove every stored copy. Returns { removed: [...] }. */
export async function deleteCredential({
  env = process.env,
  platform = process.platform,
  security = runSecurity,
  profile,
}) {
  const removed = [];
  const paths = await keyHome(profile, env);
  if (keychainAvailable(env, platform)) {
    try {
      const count = await keychainDelete(paths.account, env, security);
      if (count > 0) removed.push("keychain");
    } catch (error) {
      warn(`Keychain cleanup failed: ${error.message}`);
    }
  }
  try {
    await rm(paths.credentialsFile);
    removed.push("file");
  } catch (error) {
    if (error?.code !== "ENOENT") warn(`Could not remove ${paths.credentialsFile}: ${error.message}`);
  }
  await rm(paths.profileFile, { force: true });
  log.info("store", "credential deleted", { profile, removed });
  return { removed };
}
