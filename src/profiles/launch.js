// Creating a profile and getting it ready to launch.
//
// Everything that touches the filesystem for a named profile lives here, so
// cli.js stays a thin layer of prompts and reporting, and so the arguments
// passed through to claude are built away from the flag table.

import { mkdir, rm, stat } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

import { log } from "../logger.js";
import { claudeCredentialService } from "./keychain-name.js";
import { canonicalConfigDir, profileConfigDir, profileRoot, validateProfileName } from "./paths.js";
import { buildSeed, readDefaultConfig, writeSeed } from "./seed.js";
import { detachedShares, linkShares, materialiseSharedSettings } from "./share.js";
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

/** Claude Code's own configuration directory, which profiles borrow from. */
export function defaultConfigDir(env = process.env) {
  const configured = typeof env.CLAUDE_CONFIG_DIR === "string" ? env.CLAUDE_CONFIG_DIR.trim() : "";
  return canonicalConfigDir(configured || join(env.HOME || homedir(), ".claude"));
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
  const used = new Set(existing.map((profile) => dirname(profile.dir)));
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
  const root = dirname(canonicalConfigDir(record.dir));
  await rm(root, { recursive: true, force: true });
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
 * the user's own settings.json. The router's base URL and token are the reason
 * it exists: putting them only in the child environment loses to a user tier
 * that happens to name an endpoint, and losing there routes a profile's
 * traffic somewhere nobody asked for.
 *
 * @param {object} record
 * @param {NodeJS.ProcessEnv} [env]
 * @param {{inject?: Record<string, string> | null}} [options]
 * @returns {Promise<{configDir: string, claudeArgs: string[], occupied: string[], detached: string[], removedSettings: string[], recreated: boolean}>}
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
  const result = { configDir, claudeArgs: [], occupied: [], detached: [], removedSettings: [], recreated };

  if (share.config || share.history) {
    const linked = await linkShares({ defaultDir, configDir, share });
    result.occupied = linked.occupied;
  }
  const injecting = inject && Object.keys(inject).length > 0 ? inject : null;
  // Sharing off still writes the tier when there is something to inject: the
  // file is the only place a value reliably beats the user's own settings.
  if (injecting || share.config) {
    const shared = await materialiseSharedSettings({
      defaultDir,
      profileRootDir: dirname(configDir),
      provider: record.provider,
      inject: injecting,
    });
    if (shared) {
      // Built here rather than in cli.js: this is claude's flag, not zclaude's.
      result.claudeArgs.push("--settings", shared.path);
      result.removedSettings = shared.removed;
    }
  }
  result.detached = await detachedShares({ configDir, share });
  log.debug("profile", "launch prepared", {
    name: record.name,
    configDir,
    shared: share,
    injected: injecting ? Object.keys(injecting) : [],
    detached: result.detached,
  });
  return result;
}
