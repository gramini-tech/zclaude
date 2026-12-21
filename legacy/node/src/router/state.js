// Where the machine's router is, and getting one to answer: what a launch, the
// shim's table and `zclaude router` need, without loading the router itself.
//
// The router runs as a service (router/daemon.js) and writes a state file when
// it starts listening, so other commands can find it. The state file holds a
// bearer token, so it is 0600 and is never printed.

import { randomBytes } from "node:crypto";
import { mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { hostname } from "node:os";
import { join } from "node:path";

import { zclaudeHome } from "../config.js";
import { invalidateLaunchTable } from "../launch-table.js";
import { log, logsDir } from "../logger.js";
import { registerSecret } from "../redact.js";
import { pidExists } from "../sessions/liveness.js";
import { writeJsonAtomic } from "../store.js";
import { HOST } from "./config.js";
import { installDaemon } from "./daemon.js";

/** A fresh admission token: 32 random bytes, shaped so a log scrub can find it. */
export function mintToken() {
  const token = `zcr_${randomBytes(32).toString("base64url")}`;
  registerSecret(token);
  return token;
}

const STATE_VERSION = 1;
/** How long a state file is trusted before its port is probed again. */
const PROBE_MS = 1500;

export function routerDir(env = process.env) {
  return join(zclaudeHome(env), "router");
}

export function routerStatePath(env = process.env) {
  return join(routerDir(env), "router.json");
}

/**
 * The token that admits a session to the machine's router, kept on disk and
 * reused by every router that starts. Each routed session carries it from the
 * moment it starts, so a router that minted a new one on each start (a crash,
 * an upgrade, `launchctl kickstart`) refused every session already running
 * with a 401 until it restarted. Created once, 0600 in a 0700 directory: the
 * same reach as the state file, which has always held it.
 */
export async function routerToken(env = process.env) {
  const path = join(routerDir(env), "token");
  const held = await readFile(path, "utf8")
    .then((text) => text.trim())
    .catch(() => "");
  if (/^zcr_[\w-]{20,}$/u.test(held)) {
    registerSecret(held);
    return held;
  }
  const token = mintToken();
  await mkdir(routerDir(env), { recursive: true, mode: 0o700 });
  const tmp = `${path}.${process.pid}.tmp`;
  await writeFile(tmp, `${token}\n`, { mode: 0o600 });
  await rename(tmp, path);
  return token;
}

export function routerUrl(state) {
  return `http://${HOST}:${state.port}`;
}

/**
 * Where the standalone router is, if there is one.
 *
 * A record whose process is gone is removed rather than returned: a stale file
 * naming a dead pid is how a launch ends up pointing at a closed port.
 * @returns {Promise<{pid: number, port: number, token: string, startedAt: number} | null>}
 */
export async function readRouterState(env = process.env) {
  const path = routerStatePath(env);
  let parsed;
  try {
    parsed = JSON.parse(await readFile(path, "utf8"));
  } catch (error) {
    if (error?.code !== "ENOENT") log.debug("router", "router state unreadable", { error });
    return null;
  }
  const shaped =
    parsed?.version === STATE_VERSION && Number.isSafeInteger(parsed.pid) && Number.isSafeInteger(parsed.port);
  // A record from another machine sharing a home directory over NFS names pids
  // that are not ours to interpret.
  if (!shaped || parsed.host !== hostname()) return null;
  if (!pidExists(parsed.pid)) {
    log.debug("router", "clearing state for a router that is gone", { pid: parsed.pid });
    await rm(path, { force: true }).catch(() => {});
    return null;
  }
  return parsed;
}

export async function writeRouterState(state, env) {
  const path = routerStatePath(env);
  await writeJsonAtomic(path, { version: STATE_VERSION, ...state });
  // The router's port and pid are in the shim's table.
  await invalidateLaunchTable(env);
  return path;
}

/**
 * Whether something at this port is a router, and which.
 * @returns {Promise<{ok: boolean, port: number, pid: number, uptimeMs: number, served: number, lastServedAt: number | null} | null>}
 */
export async function probe(url, { fetchImpl = fetch, timeoutMs = PROBE_MS } = {}) {
  try {
    const response = await fetchImpl(`${url}/__zclaude/healthz`, { signal: AbortSignal.timeout(timeoutMs) });
    if (!response.ok) return null;
    const body = /** @type {any} */ (await response.json());
    return body?.ok === true ? body : null;
  } catch {
    return null;
  }
}

/**
 * The machine's router, for a launch to point its session at.
 *
 * There is one (router/daemon.js). When it is not answering, its service is
 * installed again (idempotent: a loaded one is only started, and one that was
 * booted out is loaded, which a plain start cannot do) and given a few
 * seconds; a router that still
 * does not answer leaves the launch unrouted, which is how it ran before any
 * of this, rather than starting a private one whose affinity and log no other
 * session would share.
 *
 * @param {{env?: NodeJS.ProcessEnv, fetchImpl?: typeof fetch, startImpl?: () => Promise<boolean>, waitMs?: number, pollMs?: number}} [options]
 * @returns {Promise<{url: string, token: string, adopted: boolean, close: () => Promise<void>} | null>}
 */
export async function ensureRouter({ env = process.env, fetchImpl, startImpl, waitMs = 5000, pollMs = 250 } = {}) {
  const answering = async () => {
    const state = await readRouterState(env);
    if (!state) return null;
    const url = routerUrl(state);
    return (await probe(url, { fetchImpl })) ? { url, token: state.token } : null;
  };
  let found = await answering();
  if (!found) {
    const reinstall = async () => (await installDaemon({ env, logDir: logsDir(env) })).installed;
    const started = await (startImpl ?? reinstall)().catch(() => false);
    log.info("router", "asked the service manager to start the router", { started });
    for (let waited = 0; !found && waited < waitMs; waited += pollMs) {
      await new Promise((resolve) => {
        setTimeout(resolve, pollMs);
      });
      found = await answering();
    }
  }
  if (!found) {
    log.warn("router", "the router is not answering; this session is not routed");
    return null;
  }
  return { ...found, adopted: true, close: async () => {} };
}
