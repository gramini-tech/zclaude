// The operating system's service managers, for the two things zclaude asks
// them to run: the token renewal (renew/schedule.js) and the router
// (router/daemon.js). launchd on macOS, systemd's user instance on Linux.

import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { setTimeout as sleep } from "node:timers/promises";
import { homedir, userInfo } from "node:os";
import { join, resolve as resolvePath } from "node:path";

import { zclaudeHome } from "./config.js";

// Apple's DTD identifier, which every plist carries verbatim. It is a name
// rather than a URL anything fetches, and launchd expects this exact string.
export const PLIST_DTD = ["http:", "//www.apple.com/DTDs/PropertyList-1.0.dtd"].join("");

/**
 * Run a command, never throwing: what a service manager says is data.
 * @param {string} command
 * @param {string[]} args
 * @param {{env?: NodeJS.ProcessEnv}} [options]
 * @returns {Promise<{ok: boolean, code: number | string, stdout: string, stderr: string}>}
 */
export function run(command, args, { env } = {}) {
  return new Promise((resolve) => {
    execFile(command, args, { env, timeout: 15_000, windowsHide: true }, (error, stdout, stderr) => {
      resolve({ ok: !error, code: error?.code ?? 0, stdout: String(stdout ?? ""), stderr: String(stderr ?? "") });
    });
  });
}

/** The account's own home, from the user database: HOME can be anything a caller set. */
function accountHome() {
  try {
    return userInfo().homedir || homedir();
  } catch {
    return homedir();
  }
}

/**
 * What ties a service to one zclaude home: "" for the account's own
 * ~/.zclaude, eight hex characters of its path for any other.
 *
 * launchd labels and systemd units belong to the user, not to HOME. A zclaude
 * run under a scratch HOME (a test, the installer's own checks) that used the
 * bare names would boot out or replace the live router, and every session
 * routed through it would lose its connection at once (19 Dec 2026: an
 * installer test's `--uninstall` did exactly that). With the suffix such a run
 * can only ever reach its own services.
 */
export function serviceScope(env = process.env) {
  const here = resolvePath(zclaudeHome(env));
  if (here === resolvePath(join(accountHome(), ".zclaude"))) return "";
  return createHash("sha256").update(here).digest("hex").slice(0, 8);
}

/** A launchd label for this zclaude home: `com.zclaude.router`, or `com.zclaude.router.<scope>`. */
export function scopedLabel(base, env = process.env) {
  const scope = serviceScope(env);
  return scope ? `${base}.${scope}` : base;
}

/** A systemd unit name for this zclaude home: `zclaude-router.service`, or `zclaude-router-<scope>.service`. */
export function scopedUnit(unit, env = process.env) {
  const scope = serviceScope(env);
  if (!scope) return unit;
  const dot = unit.lastIndexOf(".");
  return `${unit.slice(0, dot)}-${scope}${unit.slice(dot)}`;
}

/** launchd's name for this user's GUI session, where an agent can reach the Keychain. */
export function launchdDomain() {
  return `gui/${process.getuid?.() ?? 501}`;
}

/** Whether a systemd user instance is in charge here. */
export async function hasSystemd(env) {
  const result = await run("systemctl", ["--user", "--version"], { env });
  return result.ok;
}

/**
 * Load a LaunchAgent, replacing whatever was loaded under its label: a changed
 * plist is only read on a fresh bootstrap.
 * @param {string} label
 * @param {string} path
 * @param {{env?: NodeJS.ProcessEnv, retryMs?: number, attempts?: number}} [options]
 */
export async function loadAgent(label, path, { env, retryMs = 250, attempts = 20 } = {}) {
  await run("launchctl", ["bootout", `${launchdDomain()}/${label}`], { env });
  // bootout returns before launchd has finished taking the old job down, and a
  // bootstrap in that window is refused with error 5 ("Input/output error").
  // Taken at face value that left the router down after a restart (19 Dec
  // 2026), so a refusal of that kind is tried again for a few seconds; any
  // other refusal is final.
  let loaded = await run("launchctl", ["bootstrap", launchdDomain(), path], { env });
  for (let attempt = 1; attempt < attempts && !loaded.ok && stillGoing(loaded); attempt += 1) {
    await sleep(retryMs);
    loaded = await run("launchctl", ["bootstrap", launchdDomain(), path], { env });
  }
  return { ok: loaded.ok, detail: loaded.ok ? null : loaded.stderr };
}

/** launchd's answer while the job it is booting out is still going: exit 5, or its message. */
function stillGoing(result) {
  return result.code === 5 || /\b5: Input\/output error/u.test(result.stderr);
}

/**
 * Unload a LaunchAgent, quietly when it was not loaded.
 * @param {string} label
 * @param {{env?: NodeJS.ProcessEnv}} [options]
 */
export async function unloadAgent(label, { env } = {}) {
  await run("launchctl", ["bootout", `${launchdDomain()}/${label}`], { env });
}
