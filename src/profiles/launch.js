// Creating a profile and getting it ready to launch.
//
// Everything that touches the filesystem for a named profile lives here, so
// cli.js stays a thin layer of prompts and reporting, and so the arguments
// passed through to claude are built away from the flag table.

import { mkdir, rm, stat } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join, sep } from "node:path";

import { log } from "../logger.js";
import { claudeCredentialService } from "./keychain-name.js";
import { canonicalConfigDir, profileConfigDir, profileRoot, profilesRoot, validateProfileName } from "./paths.js";
import { buildSeed, readDefaultConfig, writeSeed } from "./seed.js";
import { detachedShares, linkShares } from "./share.js";
import { syncSettings, writeInjectSettings } from "./settings-sync.js";
import { uninstall as unschedule } from "../renew/schedule.js";
import { readRenewState, withoutProfile, writeRenewState } from "../renew/state.js";
import { listRegistered, putRegistered, removeRegistered } from "./registry.js";

/**
 * The default login's directory, `~/.claude`. CLAUDE_CONFIG_DIR is ignored on
 * purpose: this names the login plain `claude` uses, and the shell asking may
 * itself be inside a profile session with the variable set.
 */
export function defaultLoginDir(env = process.env) {
  return canonicalConfigDir(join(env.HOME || homedir(), ".claude"));
}

/**
 * Claude Code's own configuration directory, which profiles borrow from. A
 * CLAUDE_CONFIG_DIR inherited from a shell pinned to a profile names that
 * profile, never the setup profiles borrow from, so it is passed over.
 */
export function defaultConfigDir(env = process.env) {
  const configured = typeof env.CLAUDE_CONFIG_DIR === "string" ? env.CLAUDE_CONFIG_DIR.trim() : "";
  const fallback = defaultLoginDir(env);
  if (!configured) return fallback;
  const dir = canonicalConfigDir(configured);
  return dir.startsWith(profilesRoot(env) + sep) ? fallback : dir;
}

/**
 * Create a profile: directory, seed, shares, registry entry. Returns the
 * record plus what was shared and which MCP servers carry secrets.
 * @param {{name: string, provider: "anthropic" | "zai", share?: {config?: boolean, history?: boolean}, mcp?: boolean, trust?: boolean, env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform}} args
 */
export async function createProfile({
  name,
  provider,
  share = { config: true, history: true },
  mcp = false,
  trust = false,
  env = process.env,
  platform = process.platform,
}) {
  const existing = await listRegistered(env);
  const validated = validateProfileName(name, { platform, taken: existing.map((profile) => profile.name) });
  const configDir = await freeConfigDir(validated, existing, env);
  await mkdir(configDir, { recursive: true, mode: 0o700 });

  const defaultDir = defaultConfigDir(env);
  const source = await readDefaultConfig(defaultDir);
  await writeSeed(configDir, buildSeed(source, { mcp, trust }));
  const linked = await linkShares({ defaultDir, configDir, share });

  const record = await putRegistered(
    { name: validated, provider, share, dir: configDir, credentialService: claudeCredentialService(configDir) },
    env,
  );
  log.info("profile", "profile created", { name: validated, provider, share, linked: linked.linked });
  return { record, linked, seededFrom: defaultDir };
}

/**
 * A config directory for a new profile that no existing profile is using. A
 * renamed profile keeps the directory it was created with, so a new profile
 * taking the old name gets a suffix rather than another profile's login.
 */
async function freeConfigDir(name, existing, env) {
  const used = new Set(existing.filter((profile) => profile.dir).map((profile) => dirname(profile.dir)));
  for (let attempt = 1; attempt < 100; attempt += 1) {
    const candidate = attempt === 1 ? name : `${name}-${attempt}`;
    const root = profileRoot(candidate, env);
    const present = await stat(root)
      .then(() => true)
      .catch(() => false);
    if (!present && !used.has(root)) return profileConfigDir(candidate, env);
  }
  throw new Error(`No free directory for "${name}" under ${dirname(profileRoot(name, env))}.`);
}

/**
 * Delete a profile's directory and registry entry. The shares inside it are
 * symlinks, so removing the directory never reaches what they point at.
 * @param {{name: string, dir: string}} record
 */
export async function deleteProfile(record, env = process.env, { platform = process.platform } = {}) {
  const { name } = record;
  // A local model server has no directory: only its registry entry goes.
  const root = record.dir ? dirname(canonicalConfigDir(record.dir)) : null;
  if (root) await rm(root, { recursive: true, force: true });
  const removed = await removeRegistered(name, env);
  await writeRenewState(withoutProfile(await readRenewState(env), name), env).catch(() => {});

  // Nothing left to keep alive means nothing left to schedule. Leaving a timer
  // behind that wakes up to do nothing is the kind of litter an uninstall is
  // supposed to prevent.
  const remaining = (await listRegistered(env)).filter((profile) => profile.provider === "anthropic");
  const unscheduled =
    remaining.length === 0 ? await unschedule({ env, platform }).catch(() => ({ removed: [] })) : null;
  log.info("profile", "profile deleted", { name, root, removed, unscheduled: unscheduled?.removed ?? [] });
  return { root, removed, unscheduled: unscheduled?.removed ?? [] };
}

/**
 * Bring a profile's directory up to date and return what claude needs.
 *
 * `inject` are env entries that must reach Claude Code in a tier that outranks
 * every settings file, the project's included. The router's base URL and token
 * are the reason it exists: putting them only in the child environment loses
 * to any settings env block that names an endpoint, and losing there routes a
 * profile's traffic somewhere nobody asked for.
 *
 * @param {object} record
 * @param {NodeJS.ProcessEnv} [env]
 * @param {{inject?: Record<string, string> | null}} [options]
 * @returns {Promise<{configDir: string, claudeArgs: string[], occupied: string[], adopted: string[], kept: string[], detached: string[], folded: string[], preserved: string | null, settingsError: string | null, recreated: boolean}>}
 */
export async function prepareLaunch(record, env = process.env, { inject = null } = {}) {
  const configDir = canonicalConfigDir(record.dir);
  // A directory that vanished is worth saying out loud: Claude Code keys its
  // credentials by this path, so an empty directory here picks up whatever
  // login the old one had.
  const recreated = !(await stat(configDir)
    .then(() => true)
    .catch(() => false));
  await mkdir(configDir, { recursive: true, mode: 0o700 });
  const defaultDir = defaultConfigDir(env);
  const share = record.share ?? { config: true, history: true };
  const result = {
    configDir,
    claudeArgs: [],
    occupied: [],
    adopted: [],
    kept: [],
    detached: [],
    folded: [],
    preserved: null,
    settingsError: null,
    recreated,
  };

  if (share.config || share.history) {
    const linked = await linkShares({ defaultDir, configDir, share });
    Object.assign(result, { occupied: linked.occupied, adopted: linked.adopted, kept: linked.kept });
  }
  if (share.config) {
    const synced = await syncSettings({
      defaultDir,
      configDir,
      profileRootDir: dirname(configDir),
      provider: record.provider,
    });
    Object.assign(result, { folded: synced.folded, preserved: synced.preserved, settingsError: synced.error });
  }
  // Only what must beat the project's own settings goes on the command line;
  // the shared settings are the profile's user tier, read however it starts.
  const injected = await writeInjectSettings({ profileRootDir: dirname(configDir), inject });
  if (injected) result.claudeArgs.push("--settings", injected);
  result.detached = await detachedShares({ configDir, share });
  log.debug("profile", "launch prepared", {
    name: record.name,
    configDir,
    shared: share,
    injected: inject ? Object.keys(inject) : [],
    detached: result.detached,
  });
  return result;
}
