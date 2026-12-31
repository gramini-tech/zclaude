// The cdeck daemon over HTTP: the one API every client speaks.
//
// The extension knows nothing about credentials, Keychains or config files. It
// finds the daemon the way the command line does (CDECK_HOME, else ~/.cdeck,
// then router/router.json for the port and the token), calls
// `/__cdeck/api/<path>` with the token as a bearer, and renders what comes
// back. Nothing here is written to disk, so this file can be tested without VS
// Code.

"use strict";

const http = require("node:http");
const { readFileSync } = require("node:fs");
const { hostname, homedir } = require("node:os");
const { join } = require("node:path");

const { hearTime } = require("./time.js");

/** Where the API lives on the daemon. */
const PREFIX = "/__cdeck/api/";

/** The daemon listens on the loopback; nothing else is ever asked. */
const HOST = "127.0.0.1";

/** How long one call may take. */
const CALL_MS = 20_000;
/** The same for a new session: its project may be cloned first, which the daemon gives half an hour. */
const START_MS = 32 * 60_000;

/** The daemon says `: alive` every 15 s; a stream silent for three beats is treated as gone. */
const QUIET_MS = 45_000;

/** The wait before each retry of the event stream; the last one repeats. */
const BACKOFF_MS = [500, 1000, 2000, 4000, 8000];

/**
 * An agent of our own for every request. The editor patches Node's default
 * agent to follow its proxy settings; the loopback is never proxied.
 */
const AGENT = new http.Agent({ keepAlive: false });

/**
 * Why a call failed. `kind` is what a view switches on; `message` and `hint`
 * are for a person (the daemon's own words when it refused).
 * - `notRunning`: no daemon answers. The hint says what starts it.
 * - `noApi`: the daemon answers but has no API (a cdeck older than the Rust one): update it.
 * - `refused`: the daemon refused this call.
 * - `unreachable`: the daemon did not answer in time.
 */
class ApiError extends Error {
  constructor(kind, message, { hint = null, status = null } = {}) {
    super(message);
    this.name = "ApiError";
    this.kind = kind;
    this.hint = hint;
    this.status = status;
  }
}

const NOT_RUNNING = () =>
  new ApiError("notRunning", "the cdeck daemon is not running", {
    hint: "Start it with `cdeck setup services`, or run `cdeck router serve` in a terminal.",
  });

const NO_API = () =>
  new ApiError("noApi", "the cdeck on this machine has no daemon API", {
    hint: "This build of the extension needs the Rust cdeck. Update it with `cdeck self update`.",
  });

/** cdeck's home, as the command line finds it: CDECK_HOME, else ~/.cdeck. */
function cdeckHome(env = process.env) {
  const configured = String(env.CDECK_HOME ?? "").trim();
  if (configured) return configured;
  return join(env.HOME || env.USERPROFILE || homedir(), ".cdeck");
}

/**
 * The running daemon's port and token, from `<home>/router/router.json`, or
 * null when no daemon runs: no record, one left by another machine (a home
 * shared over NFS names other machines' pids), or one whose process is gone.
 * Read again for every call and every reconnect: a restarted daemon has a new
 * port and a new token. Nothing is ever removed here; the daemon is that file's
 * one writer.
 * @param {string} home
 * @param {{host?: string, kill?: (pid: number, signal: number) => void}} [options]
 */
function readDaemon(home, { host = hostname(), kill = process.kill } = {}) {
  let record;
  try {
    record = JSON.parse(readFileSync(join(home, "router", "router.json"), "utf8"));
  } catch {
    return null;
  }
  const { version, pid, port, token } = record ?? {};
  const wellFormed =
    typeof token === "string" &&
    token !== "" &&
    version === 1 &&
    record.host === host &&
    Number.isSafeInteger(pid) &&
    Number.isSafeInteger(port);
  if (!wellFormed) return null;
  try {
    kill(pid, 0);
  } catch (error) {
    // EPERM: the process exists under another user. Anything else: it is gone.
    if (error.code !== "EPERM") return null;
  }
  return { pid, port, token, startedAt: Number(record.startedAt) || 0 };
}

/** A connection that failed before any reply: the daemon stopped, or never answered. */
function connectionFailed(error) {
  if (error.code === "ETIMEDOUT") {
    return new ApiError("unreachable", "the cdeck daemon did not answer");
  }
  return NOT_RUNNING();
}

/** One HTTP exchange, settled with the status, the body as `text` and as JSON in `value` (null when there is none). `path` is the whole path. */
function send(daemon, method, path, body) {
  const patience = path === `${PREFIX}start` ? START_MS : CALL_MS;
  const payload = body === undefined ? "" : JSON.stringify(body);
  return new Promise((resolve, reject) => {
    const fail = (error) => reject(connectionFailed(error));
    const headers = { Authorization: `Bearer ${daemon.token}`, Accept: "application/json" };
    if (payload) {
      headers["Content-Type"] = "application/json";
      headers["Content-Length"] = Buffer.byteLength(payload);
    }
    const request = http.request({ host: HOST, port: daemon.port, agent: AGENT, method, path, headers }, (response) => {
      hearTime(response.headers["x-cdeck-now"]);
      const chunks = [];
      response.on("data", (chunk) => {
        chunks.push(chunk);
      });
      response.on("error", fail);
      response.on("end", () => {
        const text = Buffer.concat(chunks).toString("utf8");
        let value;
        try {
          value = text ? JSON.parse(text) : null;
        } catch {
          // Not JSON: the status says what happened, and the raw text is kept.
          value = { error: text };
        }
        resolve({ status: response.statusCode, value, text });
      });
    });
    request.on("error", fail);
    request.setTimeout(patience, () => request.destroy(Object.assign(new Error("timeout"), { code: "ETIMEDOUT" })));
    request.end(payload || undefined);
  });
}

/** The daemon's refusal, as it said it: `{error, hint}` with its status. */
function refused(status, value) {
  const message = typeof value?.error === "string" ? value.error : `the daemon answered ${status}`;
  const hint = typeof value?.hint === "string" && value.hint ? value.hint : null;
  return new ApiError("refused", message, { hint, status });
}

/** The one daemon this extension talks to; every read and write goes through it. */
class Daemon {
  /**
   * @param {{env?: NodeJS.ProcessEnv, home?: string, host?: string, kill?: (pid: number, signal: number) => void}} [options]
   */
  constructor({ env = process.env, home = cdeckHome(env), host = hostname(), kill = process.kill } = {}) {
    this.home = home;
    this.findOptions = { host, kill };
    /** What `GET self` answered for the daemon last asked, by its pid and start time. */
    this.described = new Map();
  }

  /** The running daemon, or a thrown `notRunning` error. */
  find() {
    const daemon = readDaemon(this.home, this.findOptions);
    if (!daemon) throw NOT_RUNNING();
    return daemon;
  }

  /**
   * One call: `GET profiles`, `POST use {name}`, `DELETE pin?dir=...`. The
   * record is read first, so a daemon restarted since the last call is found;
   * a token refused once is re-read once (the restart fell between the two).
   * @param {string} method
   * @param {string} path after `/__cdeck/api/`
   * @param {object} [body]
   * @returns {Promise<any>} the reply's JSON
   */
  async call(method, path, body) {
    return (await this.exchange(method, path, body)).value;
  }

  /** The body of a `GET` as it is: a file's text, whatever is in it. */
  async text(path) {
    return (await this.exchange("GET", path)).text;
  }

  /** `call`, with the whole reply. */
  async exchange(method, path, body) {
    let daemon = this.find();
    let reply = await send(daemon, method, `${PREFIX}${path}`, body);
    if (reply.status === 401) {
      daemon = this.find();
      reply = await send(daemon, method, `${PREFIX}${path}`, body);
    }
    if (reply.status === 404 && (await this.noApi(daemon))) throw NO_API();
    if (reply.status < 200 || reply.status >= 300) throw refused(reply.status, reply.value);
    return reply;
  }

  /**
   * Whether this daemon has the API at all. `GET self` is the call every
   * daemon with the API answers; one without it answers 404 to all of them.
   * Asked once per daemon (its pid and start time), so the answer is cached.
   */
  async noApi(daemon) {
    const key = `${daemon.pid}:${daemon.startedAt}:${daemon.port}`;
    if (!this.described.has(key)) {
      const reply = await send(daemon, "GET", `${PREFIX}self`);
      this.described.set(key, reply.status === 404);
    }
    return this.described.get(key);
  }

  /** Whether this daemon has the API (false), has none (true) or is not running (rejects). */
  lacksApi() {
    return this.noApi(this.find());
  }

  /**
   * A one-time link to the console, which a framed page may use: the daemon's own
   * `POST /__cdeck/ticket?embed=1`, proved with the token, the same call `cdeck open` makes.
   * @returns {Promise<string>} the link, good for one use within a minute
   */
  async mintLink() {
    const reply = await send(this.find(), "POST", "/__cdeck/ticket?embed=1", {});
    if (reply.status !== 200 || typeof reply.value?.url !== "string") throw refused(reply.status, reply.value);
    return reply.value.url;
  }

  get(path) {
    return this.call("GET", path);
  }

  post(path, body = {}) {
    return this.call("POST", path, body);
  }

  put(path, body) {
    return this.call("PUT", path, body);
  }

  delete(path) {
    return this.call("DELETE", path);
  }
}

/**
 * A server-sent-events reader: call it with each chunk of the body; every
 * event's `data` line, parsed as JSON, goes to `onEvent`. Comments (`: alive`)
 * and anything that is not JSON are skipped.
 * @param {(event: object) => void} onEvent
 */
function eventReader(onEvent) {
  let pending = "";
  return (chunk) => {
    pending = `${pending}${chunk}`.replaceAll("\r\n", "\n");
    let at = pending.indexOf("\n\n");
    for (; at !== -1; at = pending.indexOf("\n\n")) {
      const block = pending.slice(0, at);
      pending = pending.slice(at + 2);
      const data = block
        .split("\n")
        .filter((line) => line.startsWith("data:"))
        .map((line) => line.slice(5).trimStart())
        .join("\n");
      if (!data) continue;
      try {
        onEvent(JSON.parse(data));
      } catch {
        // Not an event; there is nothing to do with it.
      }
    }
  };
}

/**
 * Follow `api/events` until `stop()`.
 *
 * Every announced change (`{"kind": "use", ...}`) goes to `onEvent`. When the
 * stream drops (the daemon stopped, restarted, or went silent) it is retried
 * after a growing wait, reading router.json again each time because a
 * restarted daemon has a new port and a new token. `onDown(error)` runs once
 * per outage and `onUp()` after every connection is made, the first one
 * included, so a view says what happened once and refreshes what it missed.
 * @param {{onEvent: (event: object) => void, onDown: (error: ApiError) => void, onUp: () => void}} handlers
 * @param {{env?: NodeJS.ProcessEnv, home?: string, host?: string, kill?: (pid: number, signal: number) => void, setTimeout?: typeof setTimeout, clearTimeout?: typeof clearTimeout}} [options]
 * @returns {{stop: () => void}}
 */
function follow({ onEvent, onDown, onUp }, options = {}) {
  const env = options.env ?? process.env;
  const later = options.setTimeout ?? setTimeout;
  const cancel = options.clearTimeout ?? clearTimeout;
  const findOptions = { host: options.host ?? hostname(), kill: options.kill ?? process.kill };
  const home = options.home ?? cdeckHome(env);
  let stopped = false;
  let down = false;
  let attempt = 0;
  let wait = null;
  let quiet = null;
  let request = null;
  /** Which connection is current; a late event from an earlier one changes nothing. */
  let generation = 0;

  /**
   * End one attempt and plan the next. Called with `mine`, the attempt's
   * generation, so an old connection's last event cannot cut the new one.
   */
  const drop = (mine, error) => {
    if (mine !== generation) return;
    generation += 1;
    cancel(quiet);
    quiet = null;
    if (stopped || wait) return;
    if (!down) {
      down = true;
      onDown(error);
    }
    const ms = BACKOFF_MS[Math.min(attempt, BACKOFF_MS.length - 1)];
    attempt += 1;
    wait = later(connect, ms);
    wait.unref?.();
  };

  function connect() {
    wait = null;
    if (stopped) return;
    const mine = generation;
    const daemon = readDaemon(home, findOptions);
    if (!daemon) {
      drop(mine, NOT_RUNNING());
      return;
    }
    const headers = { Authorization: `Bearer ${daemon.token}`, Accept: "text/event-stream" };
    const arrived = eventReader(onEvent);
    const heard = () => {
      cancel(quiet);
      quiet = later(() => request?.destroy(new Error("the daemon went silent")), QUIET_MS);
      quiet.unref?.();
    };
    /** A dropped connection is the daemon's doing: said as such, in the words a person can act on. */
    const failed = (error) => drop(mine, error instanceof ApiError ? error : connectionFailed(error));
    request = http.request(
      { host: HOST, port: daemon.port, agent: AGENT, path: `${PREFIX}events`, headers },
      (response) => {
        if (response.statusCode !== 200) {
          response.resume();
          failed(
            response.statusCode === 401
              ? NOT_RUNNING()
              : response.statusCode === 404
                ? NO_API()
                : new ApiError("unreachable", `the daemon answered ${response.statusCode} to events`, {
                    status: response.statusCode,
                  }),
          );
          return;
        }
        attempt = 0;
        down = false;
        heard();
        response.on("data", (chunk) => {
          arrived(chunk.toString("utf8"));
          heard();
        });
        response.on("end", () => failed(NOT_RUNNING()));
        response.on("error", failed);
        onUp();
      },
    );
    request.on("error", failed);
    request.end();
  }

  connect();
  return {
    stop: () => {
      stopped = true;
      cancel(wait);
      cancel(quiet);
      request?.destroy();
    },
  };
}

module.exports = { ApiError, Daemon, follow, cdeckHome };
