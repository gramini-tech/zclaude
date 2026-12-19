// A profile's settings.json, kept as a managed copy of the default one.
//
// Claude Code reads user settings from $CLAUDE_CONFIG_DIR/settings.json and
// nowhere else, so a profile entered any way at all (a zclaude launch, a pinned
// shell, an editor) needs that file to carry the user's hooks, permissions,
// env and status line. It cannot be a symlink: Claude Code writes the file with
// a temp file and a rename, which would replace the link with a copy.
//
// So zclaude writes the copy, and remembers what it wrote (settings.base.json
// beside the profile's home). Next time, any difference between the profile's
// file and that base is something Claude Code wrote inside the profile, a
// /model or /permissions change made there, and it is folded back into the
// default settings.json before the copy is refreshed. The default file stays
// the one home of the user's settings; a change made on any account is a
// change for all of them.
//
// The filter matters. A settings `env` block outranks the process environment,
// so a shared block carrying authentication keys would override a profile's
// login, and for a Z.ai profile model keys would override its GLM models.
// Those paths are neither copied in nor folded back.

import { chmod, lstat, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { join } from "node:path";

import { log } from "../logger.js";
import { canonicalConfigDir } from "./paths.js";

const SETTINGS_FILE = "settings.json";
const BASE_FILE = "settings.base.json";
const BEFORE_FILE = "settings.before-sharing.json";
const INJECT_PREFIX = "session-settings-";
// zclaude 0.3 passed the whole copy with --settings under this name.
const LEGACY_FILE = "shared-settings.json";

/** Keys that would hand a profile someone else's credentials or endpoint. */
const AUTH_ENV_KEYS = Object.freeze([
  "ANTHROPIC_API_KEY",
  "ANTHROPIC_AUTH_TOKEN",
  "ANTHROPIC_BASE_URL",
  "CLAUDE_CODE_OAUTH_TOKEN",
  "CLAUDE_CONFIG_DIR",
  "CLAUDE_SECURESTORAGE_CONFIG_DIR",
]);

/** Keys that would override the models a Z.ai profile is configured to use. */
const MODEL_ENV_KEYS = Object.freeze([
  "ANTHROPIC_MODEL",
  "ANTHROPIC_DEFAULT_OPUS_MODEL",
  "ANTHROPIC_DEFAULT_SONNET_MODEL",
  "ANTHROPIC_DEFAULT_HAIKU_MODEL",
  "CLAUDE_CODE_SUBAGENT_MODEL",
  "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
  "API_TIMEOUT_MS",
]);

/** The settings paths a provider never takes from, or gives back to, the default file. */
export function privatePaths(provider) {
  const keys = provider === "zai" ? [...AUTH_ENV_KEYS, ...MODEL_ENV_KEYS] : AUTH_ENV_KEYS;
  return [...keys.map((key) => ["env", key]), ...(provider === "zai" ? [["model"]] : [])];
}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isPrivate(path, privates) {
  return privates.some((hidden) => hidden.length <= path.length && hidden.every((key, index) => path[index] === key));
}

/**
 * The default settings with a profile's private paths removed.
 * @param {unknown} settings
 * @param {{provider: "anthropic" | "zai"}} args
 */
export function filterSettings(settings, { provider }) {
  /** @type {Record<string, any>} */
  const out = isPlainObject(settings) ? structuredClone(settings) : {};
  const removed = [];
  for (const path of privatePaths(provider)) {
    const parent = path.length === 1 ? out : out[path[0]];
    const key = path.at(-1);
    if (!isPlainObject(parent) || !Object.hasOwn(parent, key)) continue;
    delete parent[key];
    removed.push(path.join("."));
  }
  if (isPlainObject(out.env) && Object.keys(out.env).length === 0) delete out.env;
  return { settings: out, removed };
}

/**
 * Every leaf where `next` differs from `base`. Objects are walked; anything
 * else, arrays included, is compared whole, because a permissions list edited
 * in a profile is one decision rather than a set of positions.
 * @returns {{path: string[], value?: unknown, deleted?: true}[]}
 */
export function diffSettings(base, next, path = []) {
  if (isPlainObject(base) && isPlainObject(next)) {
    const keys = new Set([...Object.keys(base), ...Object.keys(next)]);
    return [...keys].flatMap((key) => {
      if (!Object.hasOwn(next, key)) return [{ path: [...path, key], deleted: true }];
      if (!Object.hasOwn(base, key)) return [{ path: [...path, key], value: next[key] }];
      return diffSettings(base[key], next[key], [...path, key]);
    });
  }
  return JSON.stringify(base) === JSON.stringify(next) ? [] : [{ path, value: next }];
}

/** `target` with each change applied, creating objects on the way down. */
export function applySettingsChanges(target, changes) {
  const out = isPlainObject(target) ? structuredClone(target) : {};
  for (const change of changes) {
    if (change.path.length === 0) continue;
    let node = out;
    const parents = change.path.slice(0, -1);
    for (const key of parents) {
      if (!isPlainObject(node[key])) node[key] = {};
      node = node[key];
    }
    const key = change.path.at(-1);
    if (change.deleted) delete node[key];
    else node[key] = structuredClone(change.value);
  }
  return out;
}

const serialise = (value) => `${JSON.stringify(value, null, 2)}\n`;

const UNPARSEABLE = Symbol("unparseable");

/** Parsed JSON, `null` for a missing file, UNPARSEABLE for one that does not parse. */
async function readJson(path) {
  let raw;
  try {
    raw = await readFile(path, "utf8");
  } catch {
    return null;
  }
  try {
    return JSON.parse(raw);
  } catch {
    return UNPARSEABLE;
  }
}

/** Write through a temp file and a rename, keeping the mode the file had. */
async function writeAtomic(path, text, fallbackMode = 0o600) {
  const mode = await stat(path)
    .then((entry) => entry.mode & 0o777)
    .catch(() => fallbackMode);
  const tmp = `${path}.zclaude-${process.pid}.tmp`;
  await writeFile(tmp, text, { mode });
  await chmod(tmp, mode).catch(() => {});
  await rename(tmp, path);
}

/**
 * Bring a profile's settings.json in line with the default one, folding back
 * whatever was changed inside the profile since the last sync.
 *
 * @param {{defaultDir: string, configDir: string, profileRootDir: string, provider: "anthropic" | "zai"}} args
 * @returns {Promise<{path: string, folded: string[], preserved: string | null, error: string | null}>}
 */
export async function syncSettings({ defaultDir, configDir, profileRootDir, provider }) {
  const sourcePath = join(canonicalConfigDir(defaultDir), SETTINGS_FILE);
  const homePath = join(canonicalConfigDir(configDir), SETTINGS_FILE);
  const basePath = join(profileRootDir, BASE_FILE);
  const result = { path: homePath, folded: [], preserved: null, error: null };
  await rm(join(profileRootDir, LEGACY_FILE), { force: true });

  let source = await readJson(sourcePath);
  if (source === UNPARSEABLE) {
    // Folding into, or copying from, a file that does not parse would lose
    // whatever the person is halfway through writing. The profile keeps the
    // copy it has until the file is valid again.
    result.error = `${sourcePath} is not valid JSON; the profile keeps its last copy until it is.`;
    return result;
  }
  source ??= {};
  const privates = privatePaths(provider);
  const entry = await lstat(homePath).catch(() => null);
  const linked = Boolean(entry?.isSymbolicLink());
  const [home, base] = await Promise.all([linked ? null : readJson(homePath), readJson(basePath)]);

  if (isPlainObject(home) && isPlainObject(base)) {
    const changes = diffSettings(base, home).filter((change) => !isPrivate(change.path, privates));
    if (changes.length > 0) {
      source = applySettingsChanges(source, changes);
      await writeAtomic(sourcePath, serialise(source), 0o644);
      result.folded = changes.map((change) => change.path.join("."));
      log.info("profile", "settings changed inside a profile folded back", { sourcePath, paths: result.folded });
    }
  } else if (base === null && entry?.isFile()) {
    // A profile from before settings were managed has a file of its own, which
    // may hold choices made there. They are kept beside the profile, not merged
    // in blind: nothing says which of the two the person meant.
    result.preserved = join(profileRootDir, BEFORE_FILE);
    await rename(homePath, result.preserved);
    log.warn("profile", "unmanaged profile settings kept aside", { kept: result.preserved });
  }

  // A link here is someone's hand-made share; the managed copy replaces it.
  if (linked) await rm(homePath, { force: true });
  const next = serialise(filterSettings(source, { provider }).settings);
  const current = linked ? null : await readFile(homePath, "utf8").catch(() => null);
  if (current !== next) await writeAtomic(homePath, next);
  await writeAtomic(basePath, next);
  return result;
}

/**
 * The --settings file for values that must outrank every settings file of the
 * session, the project's included: the router's endpoint and token. Named by
 * its content, so two launches with two routers never share one file; older
 * ones are removed.
 * @param {{profileRootDir: string, inject: Record<string, string> | null}} args
 * @returns {Promise<string | null>}
 */
export async function writeInjectSettings({ profileRootDir, inject }) {
  if (!inject || Object.keys(inject).length === 0) return null;
  const text = serialise({ env: inject });
  const name = `${INJECT_PREFIX}${createHash("sha256").update(text).digest("hex").slice(0, 12)}.json`;
  const path = join(profileRootDir, name);
  // Old files are litter, not state: a session reads this file when it starts,
  // and its own environment carries the same values, so removing one under a
  // running session loses nothing. The week only keeps the directory small.
  const keepAfter = Date.now() - 7 * 24 * 60 * 60 * 1000;
  const present = await readdir(profileRootDir).catch(() => []);
  for (const entry of present) {
    if (entry === name || !entry.startsWith(INJECT_PREFIX)) continue;
    const old = join(profileRootDir, entry);
    const modified = await stat(old)
      .then((info) => info.mtimeMs)
      .catch(() => Date.now());
    if (modified < keepAfter) await rm(old, { force: true });
  }
  await writeAtomic(path, text);
  return path;
}
