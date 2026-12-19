// Z.ai keys, one per Z.ai profile, and zclaude's small state file.
//
// macOS: login Keychain through the `security` CLI (service "zclaude", account
// "zai:<profile>"), with the secret passed over stdin so it never shows up in
// `ps`. Elsewhere, or when the Keychain is unavailable: a 0600 JSON file in the
// profile's own directory.

import { spawn } from "node:child_process";
import { timingSafeEqual } from "node:crypto";
import { chmod, mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { basename, dirname, join } from "node:path";

import { flag, zclaudeHome } from "./config.js";
import { profileRoot } from "./profiles/paths.js";
import { getRegistered } from "./profiles/registry.js";
import { log } from "./logger.js";
import { registerSecret } from "./redact.js";
import { debug, warn } from "./ui/log.js";

const KEYCHAIN_SERVICE = "zclaude";
const KEYCHAIN_NOT_FOUND = 44;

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

/**
 * @param {string[]} args
 * @param {{stdinText?: string}} [options]
 * @returns {Promise<{code: number, stdout: string, stderr: string}>}
 */
function runSecurity(args, { stdinText } = {}) {
  return new Promise((resolve) => {
    const child = spawn("security", args, { stdio: ["pipe", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("error", (error) => resolve({ code: -1, stdout, stderr: error.message }));
    child.on("close", (code) => resolve({ code: code ?? -1, stdout, stderr }));
    if (stdinText !== undefined) child.stdin.write(stdinText);
    child.stdin.end();
  });
}

function keychainQuote(value) {
  return `"${String(value).replaceAll("\\", "\\\\").replaceAll('"', '\\"')}"`;
}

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

async function keychainFind(security, account) {
  const result = await security(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", account, "-w"]);
  if (result.code === KEYCHAIN_NOT_FOUND) return null;
  if (result.code !== 0)
    throw new Error(`security find-generic-password failed: ${result.stderr.trim() || `exit ${result.code}`}`);
  const secret = result.stdout.replace(/\r?\n$/u, "");
  return secret || null;
}

async function keychainDeleteAll(security, account) {
  let removed = 0;
  for (let attempt = 0; attempt < 10; attempt += 1) {
    const result = await security(["delete-generic-password", "-s", KEYCHAIN_SERVICE, "-a", account]);
    if (result.code === KEYCHAIN_NOT_FOUND) break;
    if (result.code !== 0)
      throw new Error(`security delete-generic-password failed: ${result.stderr.trim() || `exit ${result.code}`}`);
    removed += 1;
  }
  return removed;
}

async function keychainAdd(account, secret, security) {
  await keychainDeleteAll(security, account);
  // Interactive mode reads commands from stdin, keeping the secret out of argv.
  const command = `add-generic-password -a ${keychainQuote(account)} -s ${keychainQuote(KEYCHAIN_SERVICE)} -w ${keychainQuote(secret)} -U\n`;
  const result = await security(["-i"], { stdinText: command });
  if (result.code !== 0 || /error|failed/iu.test(result.stderr)) {
    throw new Error(`security add-generic-password failed: ${result.stderr.trim() || `exit ${result.code}`}`);
  }
  const stored = Buffer.from(String((await keychainFind(security, account)) ?? ""));
  const expected = Buffer.from(secret);
  if (stored.length !== expected.length || !timingSafeEqual(stored, expected)) {
    throw new Error("Keychain read-back did not match the stored secret.");
  }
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

export async function writeJsonAtomic(path, value, { mode = 0o600 } = {}) {
  const tmp = `${path}.${process.pid}.tmp`;
  await writeFile(tmp, `${JSON.stringify(value, null, 2)}\n`, { mode });
  try {
    await chmod(tmp, mode);
  } catch {
    // best effort on platforms without POSIX modes
  }
  await rename(tmp, path);
}

export async function readState(env = process.env) {
  return (await readJson(storePaths(env).stateFile)) ?? {};
}

export async function writeState(patch, env = process.env) {
  await ensureHome(env);
  const current = await readState(env);
  await writeJsonAtomic(storePaths(env).stateFile, { ...current, ...patch });
}

/** The keychain half of a lookup. A failure falls back to the file store. */
async function keychainSecret(security, account) {
  try {
    const secret = await keychainFind(security, account);
    if (!secret) log.debug("store", "no keychain item", { service: KEYCHAIN_SERVICE, account });
    return secret;
  } catch (error) {
    log.warn("store", "keychain lookup failed", { error });
    warn(`Keychain lookup failed (${error.message}); falling back to the file store.`);
    return null;
  }
}

/** The file half of a lookup, used off macOS and when the Keychain declines. */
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
  if (keychainAvailable(env, platform)) {
    const secret = await keychainSecret(security, paths.account);
    if (secret) {
      registerSecret(secret);
      log.info("store", "credential loaded", { source: "keychain", email: meta.email || null });
      return { apiKey: secret, source: "keychain", ...meta };
    }
  }
  return fileCredential(paths.credentialsFile, meta);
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
  await mkdir(dirname(paths.credentialsFile), { recursive: true, mode: 0o700 });
  let location = "file";
  if (keychainAvailable(env, platform)) {
    try {
      await keychainAdd(paths.account, apiKey, security);
      location = "keychain";
      await rm(paths.credentialsFile, { force: true });
    } catch (error) {
      warn(`Could not store the key in the macOS Keychain (${error.message}); using ${paths.credentialsFile} instead.`);
    }
  }
  if (location === "file") {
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
      const count = await keychainDeleteAll(security, paths.account);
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
