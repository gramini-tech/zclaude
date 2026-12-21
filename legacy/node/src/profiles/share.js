// What a profile borrows from the default Claude Code setup, by symlink.
//
// Directories of inputs and of session state are linked into the profile, so
// every account reads and writes one copy: one set of plugins, one set of
// transcripts, one checkpoint store. Writes land on files inside a linked
// directory and the link survives them. settings.json is the one shared input
// that cannot be linked, because Claude Code replaces it with a temp file and a
// rename; settings-sync.js keeps a managed copy instead.
//
// A profile made before an item was shared may already hold a real directory
// for it. That is adopted rather than reported: its entries move into the
// shared copy, anything that would overwrite a different file is set aside
// next to it, and the link takes its place. Nothing is deleted that was not
// already present, byte for byte, in the shared copy.

import { appendFile, lstat, mkdir, readdir, readFile, readlink, rename, rm, rmdir, symlink } from "node:fs/promises";
import { join } from "node:path";

import { log } from "../logger.js";
import { canonicalConfigDir } from "./paths.js";

/**
 * Directories that are inputs to Claude Code rather than state one account
 * owns. `plugins` holds the installs `enabledPlugins` names, with absolute
 * paths into the shared copy; `ide` holds the lock files an editor writes so a
 * terminal session can find it.
 */
export const SHARED_DIRS = Object.freeze([
  "agents",
  "commands",
  "skills",
  "rules",
  "output-styles",
  "workflows",
  "themes",
  "plugins",
  "ide",
]);

/** Single files worth sharing. Claude Code appends to these rather than replacing them. */
export const SHARED_FILES = Object.freeze(["CLAUDE.md"]);

/**
 * What a session needs to carry on under another account: the transcripts and
 * prompt history, and everything a transcript refers to by session id or hash
 * (checkpoints for rewind, pasted text, plan files, task and todo lists, the
 * environment hooks captured). Shared only when asked.
 */
export const HISTORY_DIRS = Object.freeze([
  "projects",
  "file-history",
  "paste-cache",
  "plans",
  "tasks",
  "todos",
  "session-env",
]);
export const HISTORY_FILES = Object.freeze(["history.jsonl"]);
export const HISTORY_ITEMS = Object.freeze([...HISTORY_DIRS, ...HISTORY_FILES]);

const DIRECTORIES = new Set([...SHARED_DIRS, ...HISTORY_DIRS]);

/** Items in the order a profile wants them, for the sharing it was configured with. */
function sharedItems(share) {
  return [...(share?.config ? [...SHARED_DIRS, ...SHARED_FILES] : []), ...(share?.history ? HISTORY_ITEMS : [])];
}

function exists(path) {
  return lstat(path)
    .then(() => true)
    .catch(() => false);
}

async function sameBytes(a, b) {
  const [left, right] = await Promise.all([readFile(a).catch(() => null), readFile(b).catch(() => null)]);
  return left !== null && right !== null && left.equals(right);
}

/**
 * Move every entry of `from` into `into`, recursing where both hold a
 * directory of the same name. Returns the entries left behind in `from`
 * because the shared copy already had a different file under that name.
 */
async function mergeInto(from, into) {
  await mkdir(into, { recursive: true, mode: 0o700 });
  const left = [];
  const names = await readdir(from);
  for (const name of names) {
    const source = join(from, name);
    const target = join(into, name);
    const theirs = await lstat(target).catch(() => null);
    if (!theirs) {
      await rename(source, target);
      continue;
    }
    const ours = await lstat(source);
    if (ours.isDirectory() && theirs.isDirectory()) {
      const nested = await mergeInto(source, target);
      if (nested.length === 0) await rmdir(source);
      else left.push(...nested.map((entry) => join(name, entry)));
      continue;
    }
    if (ours.isFile() && theirs.isFile() && (await sameBytes(source, target))) {
      await rm(source);
      continue;
    }
    left.push(name);
  }
  return left;
}

/** Lines of `from` that `into` lacks, appended in their order; then `from` goes. */
async function mergeLines(from, into) {
  const [ours, theirs] = await Promise.all([readFile(from, "utf8"), readFile(into, "utf8").catch(() => "")]);
  const known = new Set(theirs.split("\n"));
  const missing = ours.split("\n").filter((line) => line && !known.has(line));
  if (missing.length > 0) {
    const separator = theirs && !theirs.endsWith("\n") ? "\n" : "";
    await appendFile(into, `${separator}${missing.join("\n")}\n`, { mode: 0o600 });
  }
  await rm(from);
}

/**
 * Fold a profile's own copy of a shared item into the shared one, so a link
 * can replace it. `kept` is where anything that could not be merged went.
 * @returns {Promise<{adopted: boolean, kept: string | null}>}
 */
async function adopt(item, source, target) {
  const entry = await lstat(target);
  if (HISTORY_FILES.includes(item) && entry.isFile()) {
    await mergeLines(target, source);
    return { adopted: true, kept: null };
  }
  if (!DIRECTORIES.has(item) || !entry.isDirectory()) return { adopted: false, kept: null };
  const left = await mergeInto(target, source);
  if (left.length === 0) {
    await rmdir(target);
    return { adopted: true, kept: null };
  }
  const kept = `${target}.unmerged-${Date.now()}`;
  await rename(target, kept);
  log.warn("profile", "shared item adopted with conflicts kept aside", { item, kept, left });
  return { adopted: true, kept };
}

async function linkOne(item, source, target) {
  if (!(await exists(source))) {
    // A directory nobody has written yet is created, so the profile links to it
    // from the start instead of growing a copy of its own to adopt later.
    if (!DIRECTORIES.has(item)) return { outcome: "absent" };
    await mkdir(source, { recursive: true, mode: 0o700 });
  }
  const current = await lstat(target).catch(() => null);
  let kept = null;
  if (current?.isSymbolicLink()) {
    if ((await readlink(target).catch(() => null)) === source) return { outcome: "linked" };
    await rm(target, { force: true });
  } else if (current) {
    const merged = await adopt(item, source, target);
    if (!merged.adopted) return { outcome: "occupied" };
    ({ kept } = merged);
  }
  await symlink(source, target);
  return { outcome: kept ? "kept" : current ? "adopted" : "linked", kept };
}

/**
 * Point a profile at the shared items it was configured for.
 * @param {{defaultDir: string, configDir: string, share: {config?: boolean, history?: boolean}}} args
 */
export async function linkShares({ defaultDir, configDir, share }) {
  const from = canonicalConfigDir(defaultDir);
  const to = canonicalConfigDir(configDir);
  await mkdir(to, { recursive: true, mode: 0o700 });
  const result = { linked: [], absent: [], occupied: [], adopted: [], kept: [] };
  for (const item of sharedItems(share)) {
    const { outcome, kept } = await linkOne(item, join(from, item), join(to, item));
    if (outcome === "absent" || outcome === "occupied") {
      result[outcome].push(item);
      continue;
    }
    result.linked.push(item);
    if (outcome === "adopted") result.adopted.push(item);
    else if (outcome === "kept") result.kept.push(kept);
  }
  return result;
}

/**
 * Report shares that are no longer links, which is how an atomic write ends
 * sharing without any error.
 */
export async function detachedShares({ configDir, share }) {
  const to = canonicalConfigDir(configDir);
  const detached = [];
  for (const item of sharedItems(share)) {
    const entry = await lstat(join(to, item)).catch(() => null);
    if (entry && !entry.isSymbolicLink()) detached.push(item);
  }
  return detached;
}
