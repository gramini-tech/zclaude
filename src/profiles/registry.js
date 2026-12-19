// The list of named profiles, stored in ~/.zclaude/profiles.json.
//
// Directories are recorded at creation rather than recomputed, so changing
// ZCLAUDE_HOME later cannot silently move a profile and orphan its credentials.
// A damaged file is reported and treated as empty; it never stops a launch.

import { chmod, mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

import { zclaudeHome } from "../config.js";
import { log } from "../logger.js";
import { warn } from "../ui/log.js";
import { canonicalConfigDir, profileConfigDir } from "./paths.js";
import { CLASS_ORDER, DEFAULT_EQUIVALENT, NETWORKS, sanitizeModel, serverUrl } from "./local.js";

const REGISTRY_VERSION = 1;
/**
 * anthropic: a Claude login. zai: a Z.ai GLM Coding Plan key. vllm: a model
 * server of your own (profiles/local.js), which has no login and no config
 * directory, and is never a session's account.
 */
export const PROVIDERS = Object.freeze(["anthropic", "zai", "vllm"]);

/** Whether a record is a local model server rather than an account. */
export function isLocalServer(record) {
  return record?.provider === "vllm";
}

export function registryPath(env = process.env) {
  return join(zclaudeHome(env), "profiles.json");
}

/**
 * @typedef {object} ProfileRecord
 * @property {string} name
 * @property {"anthropic" | "zai" | "vllm"} provider
 * @property {string} dir canonical CLAUDE_CONFIG_DIR for this profile
 * @property {{config: boolean, history: boolean}} share
 * @property {string} [credentialService] derived at creation, for diagnostics
 * @property {string} [createdAt]
 * @property {string} [label]
 * @property {import("./binding.js").Binding | null} [account] which account this profile is for
 * @property {string} [url] a local server's base URL
 * @property {string} [network] where a local server is: machine, lan, vpn or internet
 * @property {{id: string, contextWindow: number | null, tools: boolean}} [model] a local server's model
 * @property {"haiku" | "sonnet" | "opus" | "fable"} [equivalent] the Claude class that model stands in for
 */

/**
 * The account a profile is for. Both uuids or nothing: one of them alone
 * cannot tell a company seat from a personal plan on the same address, which
 * is the pair this binding exists to keep apart.
 */
function sanitizeBinding(account) {
  const accountUuid = typeof account?.accountUuid === "string" ? account.accountUuid : "";
  const organizationUuid = typeof account?.organizationUuid === "string" ? account.organizationUuid : "";
  if (!accountUuid || !organizationUuid) return null;
  return {
    accountUuid,
    organizationUuid,
    email: typeof account.email === "string" ? account.email : null,
    organization: typeof account.organization === "string" ? account.organization : null,
    boundAt: typeof account.boundAt === "string" ? account.boundAt : undefined,
  };
}

/** A local server's record: a URL, where it is, one model and the class it stands in for. */
function sanitizeLocal(entry, name) {
  const model = sanitizeModel(entry.model);
  if (!model || typeof entry.url !== "string" || !/^https?:\/\//u.test(entry.url)) return null;
  // One spelling of a base URL whoever wrote the file: a trailing slash would
  // make every probe `<url>//v1/models`, which a server answers 404.
  let url;
  try {
    url = serverUrl(entry.url);
  } catch {
    return null;
  }
  return {
    name,
    provider: "vllm",
    dir: null,
    share: { config: false, history: false },
    url,
    network: Object.hasOwn(NETWORKS, entry.network) ? entry.network : "internet",
    model,
    equivalent: CLASS_ORDER.includes(entry.equivalent) ? entry.equivalent : DEFAULT_EQUIVALENT,
    createdAt: typeof entry.createdAt === "string" ? entry.createdAt : undefined,
    label: typeof entry.label === "string" ? entry.label : undefined,
    account: null,
  };
}

function sanitize(entry, name) {
  if (!entry || typeof entry !== "object") return null;
  const provider = PROVIDERS.includes(entry.provider) ? entry.provider : "anthropic";
  if (provider === "vllm") return sanitizeLocal(entry, name);
  const dir = typeof entry.dir === "string" && entry.dir.trim() ? canonicalConfigDir(entry.dir) : null;
  if (!dir) return null;
  const share = entry.share && typeof entry.share === "object" ? entry.share : {};
  return {
    name,
    provider,
    dir,
    share: { config: share.config !== false, history: share.history !== false },
    credentialService: typeof entry.credentialService === "string" ? entry.credentialService : undefined,
    createdAt: typeof entry.createdAt === "string" ? entry.createdAt : undefined,
    label: typeof entry.label === "string" ? entry.label : undefined,
    account: sanitizeBinding(entry.account),
  };
}

/** Never throws: a broken registry is reported and read as empty. */
export async function readRegistry(env = process.env) {
  const path = registryPath(env);
  let text;
  try {
    text = await readFile(path, "utf8");
  } catch (error) {
    if (error?.code !== "ENOENT") warn(`Could not read ${path}: ${error.message}`);
    return { version: REGISTRY_VERSION, profiles: {} };
  }
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch (error) {
    warn(`${path} is not valid JSON (${error.message}); treating it as empty.`);
    log.warn("profile", "registry unreadable", { path, error });
    return { version: REGISTRY_VERSION, profiles: {} };
  }
  const profiles = {};
  const entries = Object.entries(parsed?.profiles ?? {});
  for (const [name, entry] of entries) {
    const record = sanitize(entry, name);
    if (record) profiles[name] = record;
    else warn(`Ignoring malformed profile "${name}" in ${path}.`);
  }
  return { version: REGISTRY_VERSION, profiles };
}

async function writeRegistry(registry, env = process.env) {
  const path = registryPath(env);
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  const tmp = `${path}.${process.pid}.tmp`;
  await writeFile(tmp, `${JSON.stringify({ ...registry, version: REGISTRY_VERSION }, null, 2)}\n`, { mode: 0o600 });
  await chmod(tmp, 0o600).catch(() => {});
  await rename(tmp, path);
  return path;
}

/** @returns {Promise<ProfileRecord[]>} sorted by name */
export async function listRegistered(env = process.env) {
  const { profiles } = await readRegistry(env);
  return Object.values(profiles).toSorted((a, b) => a.name.localeCompare(b.name));
}

export async function getRegistered(name, env = process.env) {
  const { profiles } = await readRegistry(env);
  return profiles[name] ?? null;
}

/**
 * Add or replace a profile. The directory defaults to the standard layout but
 * is stored explicitly so it stays put.
 * @param {{name: string, provider: string, share?: {config?: boolean, history?: boolean}, dir?: string, credentialService?: string, label?: string, account?: object | null, url?: string, network?: string, model?: object, equivalent?: string}} entry
 */
export async function putRegistered(entry, env = process.env) {
  const registry = await readRegistry(env);
  if (entry.provider === "vllm") {
    const record = sanitizeLocal(
      { ...entry, createdAt: registry.profiles[entry.name]?.createdAt ?? new Date().toISOString() },
      entry.name,
    );
    if (!record) throw new Error(`"${entry.name}" needs a server URL and a model.`);
    registry.profiles[entry.name] = record;
    await writeRegistry(registry, env);
    log.info("profile", "local server registered", { name: record.name, url: record.url, network: record.network });
    return record;
  }
  const dir = canonicalConfigDir(entry.dir ?? profileConfigDir(entry.name, env));
  const record = {
    name: entry.name,
    provider: PROVIDERS.includes(entry.provider) ? entry.provider : "anthropic",
    dir,
    share: { config: entry.share?.config !== false, history: entry.share?.history !== false },
    credentialService: entry.credentialService,
    createdAt: registry.profiles[entry.name]?.createdAt ?? new Date().toISOString(),
    label: entry.label,
    // Kept across a re-register: which account a profile is for outlives any
    // change to how it is shared or where it was created from.
    account: sanitizeBinding(entry.account ?? registry.profiles[entry.name]?.account),
  };
  registry.profiles[entry.name] = record;
  await writeRegistry(registry, env);
  log.info("profile", "profile registered", { name: record.name, provider: record.provider, share: record.share });
  return record;
}

export async function patchRegistered(name, patch, env = process.env) {
  const registry = await readRegistry(env);
  const current = registry.profiles[name];
  if (!current) return null;
  const next = { ...current, ...patch, share: { ...current.share, ...patch.share } };
  registry.profiles[name] = next;
  await writeRegistry(registry, env);
  return next;
}

export async function removeRegistered(name, env = process.env) {
  const registry = await readRegistry(env);
  if (!Object.hasOwn(registry.profiles, name)) return false;
  delete registry.profiles[name];
  await writeRegistry(registry, env);
  log.info("profile", "profile unregistered", { name });
  return true;
}

/**
 * Give a profile a new name. Only the registry changes: the directory, and so
 * the Keychain item Claude Code derives from its path, stays where it is.
 * @returns {Promise<ProfileRecord | null>} the renamed record, or null when `from` does not exist
 */
export async function renameRegistered(from, to, env = process.env) {
  const registry = await readRegistry(env);
  const current = registry.profiles[from];
  if (!current) return null;
  delete registry.profiles[from];
  registry.profiles[to] = { ...current, name: to };
  await writeRegistry(registry, env);
  log.info("profile", "profile renamed", { from, to });
  return registry.profiles[to];
}

/**
 * The Z.ai profile a route means when it names none: the first by name. Null
 * when there is no Z.ai profile at all.
 */
export async function firstZaiProfile(env = process.env) {
  return (await listRegistered(env)).find((record) => record.provider === "zai")?.name ?? null;
}
