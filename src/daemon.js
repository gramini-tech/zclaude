// A zclaude process kept running by the operating system: a LaunchAgent on
// macOS, a systemd user service on Linux. The router and the sync watcher are
// each one; this is the one way they are installed, started and removed.
//
// The service manager restarts a service that crashes and leaves it down when
// it exits cleanly, so a service that finds it has nothing to do exits 0 and
// stays down until it is started again.

import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

import { installedEntry, stableNode } from "./global.js";
import { log } from "./logger.js";
import {
  PLIST_DTD,
  hasSystemd,
  launchdDomain,
  loadAgent,
  run,
  scopedLabel,
  scopedUnit,
  unloadAgent,
} from "./os-service.js";

/**
 * What a service or a schedule runs: this installation's zclaude, started by a
 * Node that survives upgrades, named in full. A scheduler starts its job with
 * a bare PATH (launchd's has no /opt/homebrew/bin, cron's is /usr/bin:/bin), so
 * leaning on the entry's `#!/usr/bin/env node` line fails every run: the
 * renewal did exactly that from 21 Sep to 20 Dec 2026 without anyone seeing.
 * @param {{args: readonly string[], env?: NodeJS.ProcessEnv, node?: string, nodeFlags?: readonly string[]}} spec
 */
export function serviceCommand({ args, env = process.env, node = process.execPath, nodeFlags = [] }) {
  const { entry } = installedEntry();
  return [stableNode(node, env), ...nodeFlags, entry, ...args];
}

const xml = (text) => String(text).replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
const home = (env) => env.HOME || homedir();

/**
 * One service.
 * @param {{label: string, unit: string, description: string, args: readonly string[], logName: string, nodeFlags?: readonly string[], restartOnUpdate?: boolean}} spec
 *   label: the launchd label; unit: the systemd unit file name (each scoped to the zclaude home,
 *   os-service.js serviceScope, so a scratch home never reaches the live service); args: what zclaude is run with;
 *   nodeFlags: what Node is started with, before the entry; restartOnUpdate: `self services` restarts a
 *   running one whose file is current, for a service with nothing in flight to cut
 */
export function defineService({
  label: labelBase,
  unit: unitBase,
  description,
  args,
  logName,
  nodeFlags = [],
  restartOnUpdate = false,
}) {
  const label = (env = process.env) => scopedLabel(labelBase, env);
  const unitOf = (env = process.env) => scopedUnit(unitBase, env);
  const agentPath = (env = process.env) => join(home(env), "Library", "LaunchAgents", `${label(env)}.plist`);
  const unitPath = (env = process.env) =>
    join(env.XDG_CONFIG_HOME || join(home(env), ".config"), "systemd", "user", unitOf(env));

  /** What the service runs: this installation's zclaude, by the Node that survives upgrades. */
  const command = ({ env = process.env, node = process.execPath } = {}) =>
    serviceCommand({ args, env, node, nodeFlags });

  /** KeepAlive on an unsuccessful exit only: a crash comes back, a clean exit stays down. */
  const plistFor = (parts, { logFile, env = process.env }) => `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "${PLIST_DTD}">
<plist version="1.0">
<dict>
  <key>Label</key><string>${label(env)}</string>
  <key>ProgramArguments</key>
  <array>${parts.map((part) => `\n    <string>${xml(part)}</string>`).join("")}
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key>
  <dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>5</integer>
  <key>StandardOutPath</key><string>${xml(logFile)}</string>
  <key>StandardErrorPath</key><string>${xml(logFile)}</string>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
`;

  const unitFor = (parts) => `[Unit]
Description=${description}

[Service]
ExecStart=${parts.map((part) => (/\s/u.test(part) ? `"${part}"` : part)).join(" ")}
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
`;

  /**
   * Install the service and start it. Idempotent: a loaded service whose file
   * is unchanged is left running (a reload restarts it, which for the router
   * cuts every reply it is streaming); one that exited cleanly (the sync
   * watch after `sync off`) is started, since nothing else brings it back; a
   * changed command is rewritten and reloaded.
   * @returns {Promise<{installed: boolean, mechanism: string, path?: string, detail?: string | null, unchanged?: boolean}>}
   */
  async function install({ env = process.env, platform = process.platform, logDir }) {
    const parts = command({ env });
    if (platform === "darwin") {
      const path = agentPath(env);
      const text = plistFor(parts, { logFile: join(logDir, logName), env });
      const status = await run("launchctl", ["print", `${launchdDomain()}/${label(env)}`], { env });
      if (status.ok && (await readFile(path, "utf8").catch(() => null)) === text) {
        // Loaded, but it may have exited 0 and stayed down: start it without a reload.
        if (/state = not running/u.test(status.stdout)) await start({ env, platform });
        return { installed: true, mechanism: "launchd", path, detail: null, unchanged: true };
      }
      await mkdir(dirname(path), { recursive: true });
      await writeFile(path, text);
      const loaded = await loadAgent(label(env), path, { env });
      log.info("service", "service loaded", { label: label(env), path, ok: loaded.ok });
      return { installed: loaded.ok, mechanism: "launchd", path, detail: loaded.detail };
    }
    if (platform !== "win32" && (await hasSystemd(env))) {
      const path = unitPath(env);
      const text = unitFor(parts);
      const active = (await run("systemctl", ["--user", "is-active", unitOf(env)], { env })).ok;
      if (active && (await readFile(path, "utf8").catch(() => null)) === text)
        return { installed: true, mechanism: "systemd", path, detail: null, unchanged: true };
      await mkdir(dirname(path), { recursive: true });
      await writeFile(path, text);
      await run("systemctl", ["--user", "daemon-reload"], { env });
      const started = await run("systemctl", ["--user", "enable", "--now", unitOf(env)], { env });
      await run("systemctl", ["--user", "restart", unitOf(env)], { env });
      return { installed: started.ok, mechanism: "systemd", path, detail: started.ok ? null : started.stderr };
    }
    return {
      installed: false,
      mechanism: "none",
      detail: `no service manager here; run \`zclaude ${args.join(" ")}\` yourself`,
    };
  }

  /** Stop and start the service if it is running, so it runs the code on disk now. */
  async function restart({ env = process.env, platform = process.platform } = {}) {
    if (platform === "darwin") {
      const status = await run("launchctl", ["print", `${launchdDomain()}/${label(env)}`], { env });
      if (status.ok && /state = running/u.test(status.stdout))
        await run("launchctl", ["kickstart", "-k", `${launchdDomain()}/${label(env)}`], { env });
      return;
    }
    if (platform !== "win32") await run("systemctl", ["--user", "try-restart", unitOf(env)], { env });
  }

  /** Start the installed service again after it exited cleanly. */
  async function start({ env = process.env, platform = process.platform } = {}) {
    if (platform === "darwin")
      return (await run("launchctl", ["kickstart", `${launchdDomain()}/${label(env)}`], { env })).ok;
    if (platform === "win32") return false;
    return (await run("systemctl", ["--user", "start", unitOf(env)], { env })).ok;
  }

  /** Take the service out entirely. */
  async function uninstall({ env = process.env, platform = process.platform } = {}) {
    if (platform === "darwin") {
      const path = agentPath(env);
      await unloadAgent(label(env), { env });
      await rm(path, { force: true });
      return { removed: true, path };
    }
    const path = unitPath(env);
    const present = await readFile(path, "utf8")
      .then(() => true)
      .catch(() => false);
    if (present) {
      await run("systemctl", ["--user", "disable", "--now", unitOf(env)], { env });
      await rm(path, { force: true });
      await run("systemctl", ["--user", "daemon-reload"], { env });
    }
    return { removed: present, path };
  }

  /**
   * After an install or update: rewrite this service's file if it is on the
   * machine and no longer what this installation would write (an older Node
   * path, a different entry), and reload it. A service that is not installed
   * stays uninstalled, and one whose file is current is left as it is,
   * running or stopped: a refresh never starts what was down.
   */
  async function refresh({ env = process.env, platform = process.platform, logDir }) {
    if (!(await installed({ env, platform }))) return { state: "absent" };
    const parts = command({ env });
    const path = platform === "darwin" ? agentPath(env) : unitPath(env);
    const want = platform === "darwin" ? plistFor(parts, { logFile: join(logDir, logName), env }) : unitFor(parts);
    if ((await readFile(path, "utf8").catch(() => null)) === want) {
      // A running process keeps the code it started with: one with nothing to cut is restarted onto
      // the new copy (the mini's sync watch ran 0.5.12 code after an update to 0.6.0, 20 Dec 2026).
      if (restartOnUpdate) await restart({ env, platform });
      return { state: restartOnUpdate ? "restarted" : "current" };
    }
    const result = await install({ env, platform, logDir });
    return { state: result.installed ? "rewritten" : "failed", detail: result.detail ?? null };
  }

  /** Whether this service's file is on the machine, loaded or not: what `self services` re-asserts. */
  async function installed({ env = process.env, platform = process.platform } = {}) {
    if (platform === "win32") return false;
    const path = platform === "darwin" ? agentPath(env) : unitPath(env);
    return (await readFile(path, "utf8").catch(() => null)) !== null;
  }

  return { label, agentPath, unitPath, command, plistFor, unitFor, install, installed, refresh, start, uninstall };
}
