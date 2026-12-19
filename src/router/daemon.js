// The one router for the machine, kept running by the operating system.
//
// Every routed session, in every terminal and editor window, talks to this
// router, so its affinity (which conversation's cache is on which account or
// model) is one map, and its log is one log. It is a LaunchAgent on macOS and a
// systemd user service on Linux, started when routing is turned on. The service
// manager restarts it if it crashes, and leaves it down when it exits cleanly:
// a router that finds routing off and nothing served for a while exits 0
// (`router serve`), after the open sessions have moved off it at their next
// turn boundaries.

import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

import { log } from "../logger.js";
import { installedEntry, stableNode } from "../global.js";
import { PLIST_DTD, hasSystemd, launchdDomain, loadAgent, run, unloadAgent } from "../os-service.js";

export const LABEL = "com.zclaude.router";
const UNIT = "zclaude-router.service";

function home(env) {
  return env.HOME || homedir();
}

export function agentPath(env = process.env) {
  return join(home(env), "Library", "LaunchAgents", `${LABEL}.plist`);
}

export function unitPath(env = process.env) {
  return join(env.XDG_CONFIG_HOME || join(home(env), ".config"), "systemd", "user", UNIT);
}

/** What the service runs: this installation's zclaude, by the Node that survives upgrades. */
export function serveCommand({ env = process.env, node = process.execPath } = {}) {
  const { entry } = installedEntry();
  return [stableNode(node, env), entry, "router", "serve"];
}

const xml = (text) => String(text).replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");

/** KeepAlive on an unsuccessful exit only: a crash comes back, a clean exit stays down. */
export function plistFor(command, { logFile }) {
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "${PLIST_DTD}">
<plist version="1.0">
<dict>
  <key>Label</key><string>${LABEL}</string>
  <key>ProgramArguments</key>
  <array>${command.map((part) => `\n    <string>${xml(part)}</string>`).join("")}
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
}

export function unitFor(command) {
  return `[Unit]
Description=zclaude router: one router for every Claude Code session on this machine

[Service]
ExecStart=${command.map((part) => (/\s/u.test(part) ? `"${part}"` : part)).join(" ")}
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
`;
}

/**
 * Install the service and start it. Idempotent: a changed command (zclaude
 * moved, Node upgraded) is rewritten and reloaded.
 * @returns {Promise<{installed: boolean, mechanism: string, path?: string, detail?: string | null, unchanged?: boolean}>}
 */
export async function installDaemon({ env = process.env, platform = process.platform, logDir }) {
  const command = serveCommand({ env });
  if (platform === "darwin") {
    const path = agentPath(env);
    const text = plistFor(command, { logFile: join(logDir, "router.log") });
    // Reloading restarts the router and cuts every reply it is streaming, so a
    // service that is loaded and unchanged is left as it is.
    const loadedNow = (await run("launchctl", ["print", `${launchdDomain()}/${LABEL}`], { env })).ok;
    if (loadedNow && (await readFile(path, "utf8").catch(() => null)) === text)
      return { installed: true, mechanism: "launchd", path, detail: null, unchanged: true };
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, text);
    const loaded = await loadAgent(LABEL, path, { env });
    log.info("router", "router service loaded", { path, ok: loaded.ok });
    return { installed: loaded.ok, mechanism: "launchd", path, detail: loaded.detail };
  }
  if (platform !== "win32" && (await hasSystemd(env))) {
    const path = unitPath(env);
    const text = unitFor(command);
    const active = (await run("systemctl", ["--user", "is-active", UNIT], { env })).ok;
    if (active && (await readFile(path, "utf8").catch(() => null)) === text)
      return { installed: true, mechanism: "systemd", path, detail: null, unchanged: true };
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, text);
    await run("systemctl", ["--user", "daemon-reload"], { env });
    const started = await run("systemctl", ["--user", "enable", "--now", UNIT], { env });
    await run("systemctl", ["--user", "restart", UNIT], { env });
    return { installed: started.ok, mechanism: "systemd", path, detail: started.ok ? null : started.stderr };
  }
  return {
    installed: false,
    mechanism: "none",
    detail: "no service manager here; run `zclaude router serve` yourself",
  };
}

/** Start the installed service again after it exited cleanly. */
export async function startDaemon({ env = process.env, platform = process.platform } = {}) {
  if (platform === "darwin") {
    const kicked = await run("launchctl", ["kickstart", `${launchdDomain()}/${LABEL}`], { env });
    return kicked.ok;
  }
  if (platform === "win32") return false;
  return (await run("systemctl", ["--user", "start", UNIT], { env })).ok;
}

/** Take the service out entirely. */
export async function uninstallDaemon({ env = process.env, platform = process.platform } = {}) {
  if (platform === "darwin") {
    const path = agentPath(env);
    await unloadAgent(LABEL, path, { env });
    await rm(path, { force: true });
    return { removed: true, path };
  }
  const path = unitPath(env);
  const present = await readFile(path, "utf8")
    .then(() => true)
    .catch(() => false);
  if (present) {
    await run("systemctl", ["--user", "disable", "--now", UNIT], { env });
    await rm(path, { force: true });
    await run("systemctl", ["--user", "daemon-reload"], { env });
  }
  return { removed: present, path };
}
