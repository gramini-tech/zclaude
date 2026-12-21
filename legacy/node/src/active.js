// Which account a claude started anywhere on this machine runs on.
//
// Two choices, both kept in ~/.zclaude/accounts.json: the machine-wide active
// account (`zclaude use`), and per-folder pins (`zclaude pin`) that override it
// for everything started inside that folder. Neither touches a login. They are
// read when a claude process starts, through the `claude` shim on PATH and the
// editor's process wrapper, and decide which config directory it gets. So a
// switch moves every session started after it, in every terminal and editor
// window, and no credential is ever copied, moved or refreshed to do it.

import { realpathSync } from "node:fs";
import { join, sep } from "node:path";

import { zclaudeHome } from "./config.js";
import { usageError } from "./errors.js";
import { canonicalConfigDir } from "./profiles/paths.js";
import { ensureHome, readJson, writeJsonAtomic } from "./store.js";
import { invalidateLaunchTable } from "./launch-table.js";

/**
 * A folder as a process started in it sees it: absolute, and through any
 * symlink to the real path, because that is what process.cwd() reports. A pin
 * stored as /var/x would otherwise never match a claude running in
 * /private/var/x. A folder that does not exist yet keeps its spelling.
 */
function realFolder(dir) {
  const canonical = canonicalConfigDir(dir);
  try {
    return realpathSync(canonical);
  } catch {
    return canonical;
  }
}

/** The default login: plain claude, with no config directory set. */
export const DEFAULT_ACCOUNT = "claude";
/** Whichever Anthropic profile has the most room when the session starts. */
export const AUTO_ACCOUNT = "auto";

export function accountsPath(env = process.env) {
  return join(zclaudeHome(env), "accounts.json");
}

/**
 * @typedef {{active: string, since: string | null, pins: Record<string, string>}} Accounts
 * @returns {Promise<Accounts>}
 */
export async function readAccounts(env = process.env) {
  const raw = (await readJson(accountsPath(env))) ?? {};
  const active = typeof raw.active === "string" && raw.active.trim() ? raw.active.trim() : DEFAULT_ACCOUNT;
  /** @type {Record<string, string>} */
  const pins = {};
  if (raw.pins && typeof raw.pins === "object") {
    const stored = Object.entries(raw.pins);
    for (const [dir, account] of stored) {
      if (typeof account === "string" && account.trim() && dir.trim()) pins[realFolder(dir)] = account.trim();
    }
  }
  return { active, since: typeof raw.since === "string" ? raw.since : null, pins };
}

async function writeAccounts(accounts, env) {
  await ensureHome(env);
  await writeJsonAtomic(accountsPath(env), accounts);
  // The active account and the pins are what the shim's table answers from.
  await invalidateLaunchTable(env);
}

/** Make `account` the machine's active one. */
export async function setActive(account, env = process.env) {
  const current = await readAccounts(env);
  const next = { ...current, active: account, since: new Date().toISOString() };
  await writeAccounts(next, env);
  return next;
}

/** Pin a folder to an account, or clear its pin with `null`. */
export async function setPin(dir, account, env = process.env) {
  if (!dir) throw usageError("A folder is needed to pin.");
  const key = realFolder(dir);
  const current = await readAccounts(env);
  const pins = { ...current.pins };
  if (account) pins[key] = account;
  else delete pins[key];
  await writeAccounts({ ...current, pins }, env);
  return { dir: key, account, pins };
}

/** The pin that governs `cwd`: the deepest pinned folder that contains it. */
export function pinFor(cwd, pins) {
  const here = realFolder(cwd);
  let best = null;
  const entries = Object.entries(pins ?? {});
  for (const [dir, account] of entries) {
    const inside = here === dir || here.startsWith(dir.endsWith(sep) ? dir : dir + sep);
    if (inside && (!best || dir.length > best.dir.length)) best = { dir, account };
  }
  return best;
}

/**
 * The account a claude starting in `cwd` gets, and why.
 *
 * A config directory already in the environment wins over both choices: it is
 * a pinned shell, or a claude started by another claude, and a session tree
 * stays on the account its root was started on.
 *
 * @returns {Promise<{source: "inherited" | "pin" | "active", account: string | null, dir?: string}>}
 */
export async function resolveAccount({ env = process.env, cwd = process.cwd() } = {}) {
  const inherited = typeof env.CLAUDE_CONFIG_DIR === "string" ? env.CLAUDE_CONFIG_DIR.trim() : "";
  if (inherited) return { source: "inherited", account: null };
  const accounts = await readAccounts(env);
  const pin = pinFor(cwd, accounts.pins);
  if (pin) return { source: "pin", account: pin.account, dir: pin.dir };
  return { source: "active", account: accounts.active };
}
