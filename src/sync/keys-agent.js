// The keys agent: sync's secrets for a process that cannot reach the Keychain.
//
// On macOS sync's secrets (the Google sign-in, the vault key, the device key,
// Claude tokens) live in the Keychain, which a process in an SSH session can
// neither read nor write (errSecInteractionNotAllowed). Like ssh-agent, one
// process in the logged-in desktop session holds the access: `zclaude sync
// keys`, run by a LaunchAgent, answers read, write and remove over a Unix
// socket in zclaude's own 0700 sync folder, and exits after a minute with
// nothing to do. A command that finds the Keychain shut to it (secrets.js)
// starts the agent through launchd, which works from SSH, and asks it.
// The secrets stay in the Keychain throughout; the socket carries one per call.

import { createConnection, createServer } from "node:net";
import { chmod, mkdir, rm } from "node:fs/promises";
import { join } from "node:path";

import { defineService } from "../daemon.js";
import { log, logsDir } from "../logger.js";
import { syncDir } from "./paths.js";

/** The LaunchAgent that runs the agent; started on demand, it exits when idle (exit 0) and stays down until asked. */
export const KEYS_SERVICE = defineService({
  label: "com.zclaude.keys",
  unit: "zclaude-keys.service",
  description: "zclaude keys: sync's Keychain secrets for commands in an SSH session",
  args: ["sync", "keys"],
  logName: "keys.log",
});

/** Set in the agent's own process: it reads the Keychain itself and never asks itself. */
export const AGENT_FLAG = "ZCLAUDE_KEYS_AGENT";
/** How long the agent waits for a next request before it exits. */
const IDLE_MS = 60_000;
/** How long a client waits for an agent it started to answer. */
const START_WAIT_MS = 8000;

export const socketPath = (env = process.env) => join(syncDir(env), "keys.sock");

/**
 * Serve the Keychain on the socket until idle.
 * @param {{env?: NodeJS.ProcessEnv, idleMs?: number, store: {read: (which: string) => Promise<string | null>, write: (which: string, value: string) => Promise<unknown>, remove: (which: string) => Promise<unknown>}}} options
 * @returns {Promise<void>} when the agent has stopped
 */
export async function serveKeys({ env = process.env, idleMs = IDLE_MS, store }) {
  const path = socketPath(env);
  await mkdir(syncDir(env), { recursive: true, mode: 0o700 });
  await rm(path, { force: true });
  let timer = null;
  const server = createServer((socket) => {
    rearm();
    let buffer = "";
    socket.setEncoding("utf8");
    socket.on("data", (chunk) => {
      buffer += chunk;
      const at = buffer.indexOf("\n");
      if (at === -1) return;
      answer(buffer.slice(0, at), store)
        .then((reply) => socket.end(`${JSON.stringify(reply)}\n`))
        .catch(() => socket.destroy());
    });
    socket.on("error", () => {});
  });
  const stopped = new Promise((resolve) => {
    server.on("close", resolve);
  });
  function rearm() {
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => server.close(), idleMs);
  }
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(path, () => resolve(undefined));
  });
  await chmod(path, 0o600);
  log.info("sync", "keys agent listening", { path });
  rearm();
  await stopped;
  await rm(path, { force: true });
  log.info("sync", "keys agent stopped: idle");
}

const NAMES = /^(?:google|vault|device|token:.+)$/u;

/** One request: `{op, which, value?}` in, `{ok, value?}` or `{ok: false, error}` out. */
async function answer(line, store) {
  try {
    const { op, which, value } = JSON.parse(line);
    if (!NAMES.test(String(which))) throw new Error(`no secret named ${which}`);
    if (op === "read") return { ok: true, value: await store.read(which) };
    if (op === "write" && typeof value === "string") {
      await store.write(which, value);
      return { ok: true };
    }
    if (op === "remove") {
      await store.remove(which);
      return { ok: true };
    }
    throw new Error(`no operation ${op}`);
  } catch (error) {
    return { ok: false, error: error.message };
  }
}

/** One request over the socket. Rejects with the connection's error code when nothing answers. */
function ask(path, request) {
  return new Promise((resolve, reject) => {
    const socket = createConnection(path);
    let buffer = "";
    socket.setEncoding("utf8");
    socket.once("connect", () => socket.write(`${JSON.stringify(request)}\n`));
    socket.on("data", (chunk) => {
      buffer += chunk;
    });
    socket.once("end", () => {
      try {
        resolve(JSON.parse(buffer));
      } catch {
        reject(new Error("the keys agent gave no answer"));
      }
    });
    socket.once("error", reject);
  });
}

/**
 * Ask the agent, starting it through launchd when nothing answers: the service
 * is installed (idempotent; a loaded one is only started) and asked again
 * until it answers or START_WAIT_MS passes.
 * @param {{op: "read" | "write" | "remove", which: string, value?: string}} request
 * @param {{env?: NodeJS.ProcessEnv, start?: () => Promise<unknown>, sleep?: (ms: number) => Promise<void>, waitMs?: number}} [options]
 * @returns {Promise<string | null | undefined>} the value read, for a read
 */
export async function askKeys(request, { env = process.env, start, sleep, waitMs = START_WAIT_MS } = {}) {
  if (Object.hasOwn(env, AGENT_FLAG)) throw new Error("the keys agent cannot reach the Keychain itself");
  const path = socketPath(env);
  const pause =
    sleep ??
    ((ms) =>
      new Promise((resolve) => {
        setTimeout(resolve, ms);
      }));
  const launch = start ?? (() => KEYS_SERVICE.install({ env, logDir: logsDir(env) }));
  let reply = null;
  let started = false;
  let waited = 0;
  while (!reply) {
    try {
      reply = await ask(path, request);
    } catch (error) {
      if (!["ENOENT", "ECONNREFUSED"].includes(error.code) || waited >= waitMs) {
        throw new Error(`the keys agent did not answer (${error.code ?? error.message})`, { cause: error });
      }
      if (!started) {
        started = true;
        await launch();
      }
      await pause(250);
      waited += 250;
    }
  }
  if (!reply.ok) throw new Error(`the keys agent refused: ${reply.error}`);
  return reply.value;
}
