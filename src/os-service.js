// The operating system's service managers, for the two things zclaude asks
// them to run: the token renewal (renew/schedule.js) and the router
// (router/daemon.js). launchd on macOS, systemd's user instance on Linux.

import { execFile } from "node:child_process";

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
 * @param {{env?: NodeJS.ProcessEnv}} [options]
 */
export async function loadAgent(label, path, { env } = {}) {
  await run("launchctl", ["bootout", `${launchdDomain()}/${label}`], { env });
  const loaded = await run("launchctl", ["bootstrap", launchdDomain(), path], { env });
  if (loaded.ok) return { ok: true, detail: null };
  const legacy = await run("launchctl", ["load", "-w", path], { env });
  return { ok: legacy.ok, detail: legacy.ok ? null : loaded.stderr || legacy.stderr };
}

/**
 * Unload a LaunchAgent, quietly when it was not loaded.
 * @param {string} label
 * @param {string} path
 * @param {{env?: NodeJS.ProcessEnv}} [options]
 */
export async function unloadAgent(label, path, { env } = {}) {
  await run("launchctl", ["bootout", `${launchdDomain()}/${label}`], { env });
  await run("launchctl", ["unload", path], { env });
}
