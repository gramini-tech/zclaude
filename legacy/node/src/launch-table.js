// The launch table: what the `claude` shim needs to start claude on the right
// account without starting Node.
//
// Node costs about 55 ms before zclaude runs a line, and every `claude` on the
// machine goes through the shim, so the shim does the common case itself: it
// reads this table (a file zclaude generates, as shell code on macOS and Linux
// and as a batch file on Windows), matches the folder against the pins, looks up
// the profile, sets its config directory and the router's variables, and execs
// claude. Anything the table cannot answer goes to `zclaude exec` as before:
// an inherited custom header, a Z.ai profile (its key belongs in the Keychain,
// not here), `auto` with no fresh pick, a router that is not running.
//
// The table is never edited, only replaced whole by `zclaude exec`, and removed
// (invalidateLaunchTable) by every write that would change an answer: the
// active account, a pin, the profiles, the route table, the router's state. A
// shim that finds no table takes the Node path once, which writes a new one, so
// a stale answer cannot outlive the change that made it stale.

import { readFile, rm } from "node:fs/promises";
import { join } from "node:path";

import { zclaudeHome } from "./config.js";
import { writeTextAtomic } from "./store.js";

/** The table's format version, checked by the shims; a shim of another version takes the Node path. */
export const TABLE_VERSION = 1;
/** How long an `auto` pick stands when nothing else refreshes it (no router): a usage window moves little in that time. */
export const AUTO_PICK_SECONDS = 300;

export const launchTablePath = (env = process.env, platform = process.platform) =>
  join(zclaudeHome(env), platform === "win32" ? "launch.cmd" : "launch.env");

/**
 * Remove the table, so the next launch takes the Node path and writes a new
 * one. Silent: every writer of zclaude's state awaits it after its own write,
 * and a table already gone is the outcome wanted.
 */
export async function invalidateLaunchTable(env = process.env) {
  await Promise.all(
    ["launch.env", "launch.cmd"].map((name) => rm(join(zclaudeHome(env), name), { force: true }).catch(() => {})),
  );
}

/**
 * Whether the table needs writing again: it is missing, from another format
 * version, or (on the shell table) holds an `auto` pick past its time, which
 * the shim refuses and sends here. One small read; anything else that changes
 * an answer has removed the table already.
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, now?: number}} [options]
 */
export async function launchTableStale({ env = process.env, platform = process.platform, now = Date.now() } = {}) {
  const text = await readFile(launchTablePath(env, platform), "utf8").catch(() => null);
  if (text === null || !text.includes(`ZC_V=${TABLE_VERSION}`)) return true;
  const pickedAt = Number(/^ZC_AUTO_AT=(\d+)$/mu.exec(text)?.[1] ?? 0);
  return pickedAt > 0 && Math.floor(now / 1000) - pickedAt >= AUTO_PICK_SECONDS;
}

const sh = (value) => `'${String(value ?? "").replaceAll("'", `'\\''`)}'`;
/** A value inside a batch `set "NAME=value"`: only % is special there. */
const bat = (value) => String(value ?? "").replaceAll("%", "%%");

/**
 * @typedef {object} TableInput
 * @property {string} claude the real claude
 * @property {string} active the account new sessions start on ("claude" is the default login)
 * @property {{name: string, at: number} | null} autoPick the account `auto` stands for now, and when that was decided
 * @property {Array<{dir: string, account: string}>} pins
 * @property {Array<{name: string, dir: string, settings: string | null}>} profiles Claude profiles the shim may start
 * @property {{url: string, port: string, token: string, pid: number} | null} router null when routing is off
 * @property {Record<string, string>} [extra] the passthrough lines of the user's settings file, given to every launch
 */

/** A name the shell and cmd.exe both take as a variable, and nothing else: a line that is not one is left out. */
const VARIABLE = /^[A-Z_a-z]\w*$/u;
const extras = (input) => Object.entries(input.extra ?? {}).filter(([name]) => VARIABLE.test(name));

/** Pins longest folder first, so a pin inside another wins, as pinFor decides. */
const byDepth = (pins) => pins.toSorted((a, b) => b.dir.length - a.dir.length);

/** The table as POSIX shell, sourced by the shim. */
export function shellTable(input) {
  const pinCases = byDepth(input.pins).map(({ dir, account }) => `    ${sh(`${dir}/`)}*) pin=${sh(account)} ;;`);
  const profileCases = input.profiles.map(
    ({ name, dir, settings }) => `    ${sh(name)}) dir=${sh(dir)}; settings=${sh(settings ?? "")} ;;`,
  );
  return [
    "# Written by zclaude: the account a `claude` started here runs on. Generated, never edited; deleting it is safe.",
    `ZC_V=${TABLE_VERSION}`,
    `ZC_CLAUDE=${sh(input.claude)}`,
    `ZC_ACTIVE=${sh(input.active)}`,
    `ZC_AUTO=${sh(input.autoPick?.name ?? "")}`,
    `ZC_AUTO_AT=${Math.floor((input.autoPick?.at ?? 0) / 1000)}`,
    `ZC_ROUTED=${input.router ? 1 : 0}`,
    `ZC_ROUTER_PID=${input.router?.pid ?? 0}`,
    `ZC_BASE_URL=${sh(input.router?.url ?? "")}`,
    `ZC_PORT=${sh(input.router?.port ?? "")}`,
    `ZC_TOKEN=${sh(input.router?.token ?? "")}`,
    ...extras(input).map(([name, value]) => `export ${name}=${sh(value)}`),
    "zc_pin() {",
    '  case "$1/" in',
    ...pinCases,
    "    *) pin='' ;;",
    "  esac",
    "}",
    "zc_profile() {",
    '  case "$1" in',
    "    'claude') dir=''; settings='' ;;",
    ...profileCases,
    "    *) return 1 ;;",
    "  esac",
    "}",
    "",
  ].join("\n");
}

/**
 * The table as a batch file the Windows shim calls: with no argument it sets
 * the values; `pin <folder>` sets ZC_PIN; `profile <name>` sets ZC_DIR and
 * returns 1 for a profile the shim cannot start itself.
 */
export function batchTable(input) {
  const pinLines = byDepth(input.pins).map(({ dir, account }) => {
    const prefix = dir.endsWith("\\") ? dir : `${dir}\\`;
    return `if /i "%ZC_HERE:~0,${prefix.length}%"=="${bat(prefix)}" ( set "ZC_PIN=${bat(account)}" & exit /b 0 )`;
  });
  const profileLines = input.profiles.map(
    ({ name, dir }) => `if /i "%~2"=="${bat(name)}" ( set "ZC_DIR=${bat(dir)}" & exit /b 0 )`,
  );
  return [
    "@rem Written by zclaude: the account a `claude` started here runs on. Generated, never edited; deleting it is safe.",
    'if "%~1"=="pin" goto :pin',
    'if "%~1"=="profile" goto :profile',
    `set "ZC_V=${TABLE_VERSION}"`,
    `set "ZC_CLAUDE=${bat(input.claude)}"`,
    `set "ZC_ACTIVE=${bat(input.active)}"`,
    `set "ZC_AUTO=${bat(input.autoPick?.name ?? "")}"`,
    `set "ZC_ROUTED=${input.router ? 1 : 0}"`,
    ...extras(input).map(([name, value]) => `set "${name}=${bat(value)}"`),
    "exit /b 0",
    ":pin",
    'set "ZC_PIN="',
    'set "ZC_HERE=%~2\\"',
    ...pinLines,
    "exit /b 0",
    ":profile",
    'set "ZC_DIR="',
    'if /i "%~2"=="claude" exit /b 0',
    ...profileLines,
    "exit /b 1",
    "",
  ].join("\r\n");
}

/**
 * Write the table for this platform, replacing the old one whole.
 * @param {TableInput} input
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform}} [options]
 */
export async function writeLaunchTable(input, { env = process.env, platform = process.platform } = {}) {
  const text = platform === "win32" ? batchTable(input) : shellTable(input);
  await writeTextAtomic(launchTablePath(env, platform), text);
}
