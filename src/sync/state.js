// What is synced, read from and written to this machine's own state.
//
// The synced state is a set of keys, each with a JSON value:
//
//   profile/<name>   a profile as the registry keeps it, minus this machine's paths
//   secret/<name>    its credential: a Z.ai key, or a Claude account's one-year token
//   router           the route table and mode
//   active           the account new sessions start on
//   pin/<folder>     a folder's own account, the folder written from the home directory (~/...)
//
// Never synced: the default login (it belongs to Claude Code), usage, sessions,
// logs, the router's admission token, the Google sign-in and the vault key.
//
// A profile is created here through createProfile, as `zclaude account add`
// does, and removed through deleteProfile, as `zclaude account remove` does, so
// a synced profile is indistinguishable from one made on this machine.

import { homedir } from "node:os";
import { isAbsolute, join, relative } from "node:path";
import { stat } from "node:fs/promises";

import { readAccounts, setActive, setPin, DEFAULT_ACCOUNT } from "../active.js";
import { log } from "../logger.js";
import { createProfile, deleteProfile } from "../profiles/launch.js";
import {
  getRegistered,
  isLocalServer,
  listRegistered,
  patchRegistered,
  putRegistered,
  renameRegistered,
} from "../profiles/registry.js";
import { routerConfigPath, writeRouterConfig } from "../router/config.js";
import { deleteCredential, loadCredential, readJson, saveCredential } from "../store.js";
import { readSecret, removeSecret, writeSecret } from "./secrets.js";
import { installSyncedLogin } from "./tokens.js";

/** The profile fields that describe it on any machine; `dir` and credential service names are this machine's. */
const PORTABLE = Object.freeze(["provider", "share", "label", "url", "network", "model", "equivalent", "account"]);

function portable(record) {
  return Object.fromEntries(
    PORTABLE.filter((field) => record[field] !== undefined).map((field) => [field, record[field]]),
  );
}

/** A folder as synced: from the home directory when it is under it, so it lands on the same place on every machine. */
export function portableFolder(dir, home = homedir()) {
  const rel = relative(home, dir);
  return rel && !rel.startsWith("..") && !isAbsolute(rel) ? `~/${rel}` : dir;
}

/** A synced folder as this machine names it. */
export function localFolder(folder, home = homedir()) {
  return folder.startsWith("~/") ? join(home, folder.slice(2)) : folder;
}

/**
 * This machine's synced state, as keys and values.
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: Function, home?: string}} [options]
 * @returns {Promise<Map<string, unknown>>}
 */
export async function snapshot({ env = process.env, platform = process.platform, security, home = homedir() } = {}) {
  const out = new Map();
  const records = await listRegistered(env);
  // Each profile's secret is read at once (a Keychain read is a process start).
  const secrets = await Promise.all(records.map((record) => secretOf(record, { env, platform, security })));
  for (const [index, record] of records.entries()) {
    out.set(`profile/${record.name}`, portable(record));
    const secret = secrets.at(index);
    if (secret) out.set(`secret/${record.name}`, secret);
  }
  // The table as written, not as loaded with defaults: a machine that never
  // touched routing has nothing to say about it.
  const written = await readJson(routerConfigPath(env));
  if (written) out.set("router", written);
  const accounts = await readAccounts(env);
  if (accounts.active !== DEFAULT_ACCOUNT) out.set("active", accounts.active);
  for (const [dir, account] of Object.entries(accounts.pins)) out.set(`pin/${portableFolder(dir, home)}`, account);
  return out;
}

async function secretOf(record, { env, platform, security }) {
  if (record.provider === "zai") {
    const stored = await loadCredential({ env, platform, security, profile: record.name }).catch(() => null);
    return stored?.apiKey ? { kind: "zai", apiKey: stored.apiKey, email: stored.email || "" } : null;
  }
  if (record.provider === "anthropic") {
    const token = await readSecret(`token:${record.name}`, { env, platform, security }).catch(() => null);
    return token ? { kind: "claude-token", ...JSON.parse(token) } : null;
  }
  return null;
}

/**
 * Make this machine's state hold `value` at `key` (null: remove it).
 * @param {string} key
 * @param {unknown} value
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: Function, home?: string}} [options]
 * @returns {Promise<string>} what was done, for the log and `sync status`
 */
export async function apply(
  key,
  value,
  { env = process.env, platform = process.platform, security, home = homedir() } = {},
) {
  const [kind, ...rest] = key.split("/");
  const name = rest.join("/");
  if (kind === "profile") return applyProfile(name, value, { env, platform });
  if (kind === "secret") return applySecret(name, value, { env, platform, security });
  if (kind === "router") {
    if (value) await writeRouterConfig(/** @type {object} */ (value), { env });
    return value ? "router table updated" : "router table left alone";
  }
  if (kind === "active") {
    const account = typeof value === "string" && value ? value : DEFAULT_ACCOUNT;
    await setActive(account, env);
    return `new sessions start on ${account}`;
  }
  if (kind === "pin") {
    const dir = localFolder(name, home);
    const present = await stat(dir)
      .then((info) => info.isDirectory())
      .catch(() => false);
    if (!present) return `${name} is not on this machine; its pin waits for it`;
    await setPin(dir, typeof value === "string" ? value : null, env);
    return value ? `${name} pinned to ${value}` : `${name} unpinned`;
  }
  log.warn("sync", "a synced key this zclaude does not know", { key });
  return `${key} is not something this zclaude syncs; update zclaude`;
}

/** A short machine name for a profile moved aside: "MacBook-Pro.local" -> "macbook-pro". */
export function hostTag(label) {
  const words = String(label ?? "")
    .toLowerCase()
    .replace(/\.local$/u, "")
    .split(/[^a-z0-9]+/u)
    .filter(Boolean);
  return words.join("-") || "here";
}

/**
 * Move this machine's profile `name` aside to `<name>-<host>` (a free name),
 * keeping its directory, login and synced token, so a same-named profile from
 * the vault can take the name. Returns the new name.
 */
/**
 * @param {string} name
 * @param {string} label
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any}} [options]
 */
export async function moveAside(name, label, { env = process.env, platform = process.platform, security } = {}) {
  const taken = new Set((await listRegistered(env)).map((record) => record.name));
  const base = `${name}-${hostTag(label)}`;
  let suffix = 1;
  while (taken.has(suffix === 1 ? base : `${base}-${suffix}`)) suffix += 1;
  const target = suffix === 1 ? base : `${base}-${suffix}`;
  await renameRegistered(name, target, env);
  const token = await readSecret(`token:${name}`, { env, platform, security }).catch(() => null);
  if (token) {
    await writeSecret(`token:${target}`, token, { env, platform, security });
    await removeSecret(`token:${name}`, { env, platform, security }).catch(() => {});
  }
  log.info("sync", "profile moved aside for the vault's of the same name", { from: name, to: target });
  return target;
}

async function applyProfile(name, value, { env, platform }) {
  const existing = await getRegistered(name, env).catch(() => null);
  if (value === null) {
    if (!existing) return `${name} already gone`;
    await deleteProfile(existing, env, { platform });
    return `${name} removed`;
  }
  const fields = /** @type {Record<string, any>} */ (value);
  if (!existing) {
    if (fields.provider === "vllm") {
      await putRegistered({ ...fields, name, provider: "vllm" }, env);
    } else {
      await createProfile({ name, provider: fields.provider, share: fields.share, env, platform });
      const changed = Object.fromEntries(
        Object.entries(fields).filter(([field]) => field === "label" || field === "account"),
      );
      if (Object.keys(changed).length > 0) await patchRegistered(name, changed, env);
    }
    return `${name} added`;
  }
  if (isLocalServer(existing) || fields.provider === "vllm") {
    await putRegistered({ ...existing, ...fields, name }, env);
    return `${name} updated`;
  }
  await patchRegistered(
    name,
    Object.fromEntries(Object.entries(fields).filter(([field]) => field !== "provider")),
    env,
  );
  return `${name} updated`;
}

async function applySecret(name, value, { env, platform, security }) {
  const given = /** @type {Record<string, any> | null} */ (value);
  const record = await getRegistered(name, env).catch(() => null);
  if (given === null) {
    if (record?.provider === "zai") await deleteCredential({ env, platform, security, profile: name });
    await removeSecret(`token:${name}`, { env, platform, security }).catch(() => {});
    return `${name}'s synced credential removed`;
  }
  if (given.kind === "zai") {
    await saveCredential(
      { apiKey: given.apiKey, email: given.email ?? "", source: "sync" },
      { env, platform, security, profile: name },
    );
    return `${name}'s Z.ai key stored`;
  }
  if (given.kind === "claude-token") {
    const token = Object.fromEntries(Object.entries(given).filter(([field]) => field !== "kind"));
    await writeSecret(`token:${name}`, JSON.stringify(token), { env, platform, security });
    const installed = record ? await installSyncedLogin(record, { env, platform, security }) : "no-token";
    return installed === "installed"
      ? `${name} signed in here with its synced one-year token`
      : `${name}'s Claude token stored (this machine keeps its own login for it)`;
  }
  return `${name}: a credential kind this zclaude does not know`;
}

/** Whether the router config file exists, for status. */
export async function routerTableWritten(env = process.env) {
  return Boolean(await readJson(routerConfigPath(env)));
}
