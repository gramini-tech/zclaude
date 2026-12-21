// Structured run log for post-mortems. One JSON-lines file per run under
// ~/.zclaude/logs (oldest pruned), every line redacted before it is written.
//
// Levels: error < warn < info < debug < trace. Categories tag the subsystem
// (cli, config, profile, auth, callback, provision, store, zai, http, claude,
// console). Both are filterable through the environment or CLI flags; see
// configureLogger().

import { closeSync, mkdirSync, openSync, readdirSync, readFileSync, unlinkSync, write, writeSync } from "node:fs";
import { dirname, join } from "node:path";

import { flag, VERSION, zclaudeHome } from "./config.js";
import { redact } from "./redact.js";

const LEVELS = Object.freeze({ error: 0, warn: 1, info: 2, debug: 3, trace: 4 });
const CATEGORIES = Object.freeze([
  "cli",
  "config",
  "profile",
  "auth",
  "callback",
  "provision",
  "store",
  "zai",
  "swap",
  "usage",
  "renew",
  "http",
  "claude",
  "console",
  // Categories the source already logs to. Without them here a filter naming
  // one returns nothing, which is how `ZCLAUDE_LOG_CATEGORIES=auto` read as an
  // empty log rather than as a typo.
  "auto",
  "sessions",
  "vscode",
  "router",
]);
const DEFAULT_KEEP = 30;
/**
 * A run log this young is kept whatever the count: an incident is read from
 * the hour it happened, and a burst of runs (an editor starting sessions, a
 * test pass) once pushed the minutes before a router outage out of a count of
 * thirty within minutes (19 Dec 2026). MAX_RUN_LOGS bounds the directory when
 * something runs zclaude in a loop; a run log is a few KB.
 */
const RECENT_MS = 24 * 60 * 60 * 1000;
const MAX_RUN_LOGS = 1000;
const DEFAULT_LEVEL = "debug";

const state = {
  enabled: false,
  level: LEVELS[DEFAULT_LEVEL],
  include: null,
  exclude: new Set(),
  file: null,
  /** The run log, opened once: one open per run rather than one per line. */
  fd: null,
  /** Lines waiting for the next write, and the batch the kernel is writing now. */
  pending: [],
  writing: null,
  exitHooked: false,
  started: Date.now(),
  failed: false,
  seq: 0,
};

function parseLevel(value, fallback) {
  const name = String(value ?? "")
    .trim()
    .toLowerCase();
  if (["off", "none", "silent"].includes(name)) return -1;
  return Object.hasOwn(LEVELS, name) ? LEVELS[name] : fallback;
}

/** "auth,http" includes only those; "-http,-console" excludes. Mixed forms combine. */
export function parseCategories(value) {
  const include = new Set();
  const exclude = new Set();
  const tokens = String(value ?? "").split(",");
  for (const raw of tokens) {
    const token = raw.trim().toLowerCase();
    if (!token) continue;
    if (token.startsWith("-") || token.startsWith("!")) exclude.add(token.slice(1));
    else include.add(token);
  }
  return { include: include.size > 0 ? include : null, exclude };
}

export function logsDir(env = process.env) {
  const custom = typeof env.ZCLAUDE_LOG_DIR === "string" ? env.ZCLAUDE_LOG_DIR.trim() : "";
  return custom || join(zclaudeHome(env), "logs");
}

function stamp(date) {
  const pad = (n, w = 2) => String(n).padStart(w, "0");
  return `${date.getFullYear()}${pad(date.getMonth() + 1)}${pad(date.getDate())}-${pad(date.getHours())}${pad(date.getMinutes())}${pad(date.getSeconds())}-${pad(date.getMilliseconds(), 3)}`;
}

function isRunLogName(name) {
  if (!name.startsWith("zclaude-") || !name.endsWith(".log")) return false;
  const parts = name.slice(8, -4).split("-");
  return parts.length >= 3 && parts.length <= 4 && parts.every((part) => /^\d+$/u.test(part));
}

/** Newest first. */
export function listLogs(env = process.env) {
  try {
    return readdirSync(logsDir(env))
      .filter(isRunLogName)
      .toSorted((a, b) => b.localeCompare(a))
      .map((name) => join(logsDir(env), name));
  } catch {
    return [];
  }
}

/** When a run log's name says it started, as local time (stamp), or 0 for a name that does not parse. */
function startedAt(path) {
  const match = /zclaude-(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})-/u.exec(path);
  if (!match) return 0;
  const [, year, month, day, hour, minute, second] = match.map(Number);
  return new Date(year, month - 1, day, hour, minute, second).getTime();
}

/**
 * Keep the newest `keep` run logs (this run's among them: it is open by the
 * time this runs) and every one from the last RECENT_MS, up to MAX_RUN_LOGS.
 */
function prune(env, keep, now = Date.now()) {
  const stale = listLogs(env).filter(
    (path, index) => index >= Math.max(keep, 1) && (index >= MAX_RUN_LOGS || now - startedAt(path) >= RECENT_MS),
  );
  for (const path of stale) {
    try {
      unlinkSync(path);
    } catch {
      // another process may have removed it
    }
  }
}

function sanitize(value, depth = 0) {
  if (value instanceof Error) {
    const { name, message, stack, code, exitCode } = /** @type {Error & {code?: unknown, exitCode?: unknown}} */ (
      value
    );
    return { name, message, stack, code, exitCode };
  }
  if (Array.isArray(value)) return depth > 3 ? "[array]" : value.map((item) => sanitize(item, depth + 1));
  if (value && typeof value === "object") {
    if (depth > 3) return "[object]";
    const out = {};
    for (const [key, item] of Object.entries(value)) out[key] = sanitize(item, depth + 1);
    return out;
  }
  return value;
}

function applyFilters({ env, level, categories }) {
  const filters = parseCategories(categories ?? env.ZCLAUDE_LOG_CATEGORIES);
  const unknown = [...(filters.include ?? []), ...filters.exclude].filter((name) => !CATEGORIES.includes(name));
  if (unknown.length > 0) {
    process.stderr.write(
      `zclaude: unknown log categories ignored: ${unknown.join(", ")} (known: ${CATEGORIES.join(", ")})\n`,
    );
  }
  state.level = parseLevel(level ?? env.ZCLAUDE_LOG_LEVEL, LEVELS[DEFAULT_LEVEL]);
  state.include = filters.include;
  state.exclude = filters.exclude;
  state.started = Date.now();
  state.failed = false;
  state.seq = 0;
}

/**
 * Pick the file for this run. Old runs are pruned on the next turn of the event
 * loop, so the directory listing and the deletes never sit in front of the
 * command this run is for. The file is opened by its first line (`fdFor`).
 */
function openRunFile({ env, file, envTarget }) {
  const explicit = file || (envTarget.toLowerCase() === "off" ? "" : envTarget);
  if (explicit) return explicit;
  const keep = Number(env.ZCLAUDE_LOG_KEEP) > 0 ? Math.floor(Number(env.ZCLAUDE_LOG_KEEP)) : DEFAULT_KEEP;
  setImmediate(() => prune(env, keep));
  return join(logsDir(env), `zclaude-${stamp(new Date())}-${process.pid}.log`);
}

/**
 * The run log's descriptor, opened by the first line written: one open a run,
 * and none for a run that logs nothing. Its directory is made only when the
 * open finds it missing.
 */
function fdFor() {
  if (state.fd !== null) return state.fd;
  const path = /** @type {string} */ (state.file);
  try {
    state.fd = openSync(path, "a", 0o600);
  } catch (error) {
    if (/** @type {NodeJS.ErrnoException} */ (error).code !== "ENOENT") throw error;
    mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
    state.fd = openSync(path, "a", 0o600);
  }
  return state.fd;
}

/**
 * Write what is waiting, off the event loop: one write per batch, never one per
 * line, and never a synchronous call on a path a request or a launch waits on.
 * The router logs through here, so a blocking write would stall every request
 * in flight behind it.
 */
function drain() {
  if (state.writing !== null || state.pending.length === 0 || state.file === null) return;
  let fd;
  try {
    fd = fdFor();
  } catch (error) {
    disable(error);
    return;
  }
  const batch = state.pending.join("");
  state.pending = [];
  state.writing = batch;
  write(fd, batch, null, "utf8", (error) => {
    // A file closed or flushed meanwhile has taken this batch over already.
    if (state.fd !== fd || state.writing !== batch) return;
    state.writing = null;
    if (error) {
      disable(error);
      return;
    }
    drain();
    if (state.writing === null) for (const resolve of settled.splice(0)) resolve();
  });
}

/** @type {Array<(value?: unknown) => void>} */
const settled = [];

/** Resolves once every line logged so far is on disk. */
export function logSettled() {
  if (state.writing === null && state.pending.length === 0) return Promise.resolve();
  return new Promise((resolve) => {
    settled.push(resolve);
  });
}

/**
 * Everything not yet on disk, written now. The process is ending (`exit`
 * handlers cannot wait), or a reader in this process wants the file whole. A
 * batch still in the kernel's hands is written again rather than risked: a
 * repeated line carries the same `seq`, a lost one is gone.
 */
export function flushLog() {
  if (state.file === null) return;
  const rest = (state.writing ?? "") + state.pending.join("");
  state.pending = [];
  state.writing = null;
  try {
    if (rest) writeSync(fdFor(), rest);
  } catch (error) {
    disable(error);
  }
  for (const resolve of settled.splice(0)) resolve();
}

function disable(error) {
  state.enabled = false;
  state.pending = [];
  if (state.failed) return;
  state.failed = true;
  process.stderr.write(`zclaude: run log disabled (${error.message})\n`);
}

function closeRunFile() {
  flushLog();
  state.file = null;
  if (state.fd === null) return;
  try {
    closeSync(state.fd);
  } catch {
    // already closed
  }
  state.fd = null;
}

/**
 * Configure the run log. Precedence: explicit options > environment > defaults.
 * @param {{env?: NodeJS.ProcessEnv, level?: string, file?: string, disabled?: boolean, categories?: string, argv?: string[]}} [options]
 */
export function configureLogger({ env = process.env, level, file, disabled, categories, argv } = {}) {
  const envTarget = typeof env.ZCLAUDE_LOG === "string" ? env.ZCLAUDE_LOG.trim() : "";
  const off = disabled || flag(env, "ZCLAUDE_NO_LOG") || envTarget.toLowerCase() === "off";
  applyFilters({ env, level, categories });
  closeRunFile();
  if (off || state.level < 0) {
    state.enabled = false;
    state.file = null;
    return null;
  }
  try {
    state.file = openRunFile({ env, file, envTarget });
    if (!state.exitHooked) {
      state.exitHooked = true;
      process.on("exit", flushLog);
    }
    state.enabled = true;
  } catch (error) {
    state.enabled = false;
    state.file = null;
    state.failed = true;
    process.stderr.write(`zclaude: run log disabled (${error.message})\n`);
    return null;
  }
  emit("info", "cli", "run started", {
    version: VERSION,
    node: process.version,
    platform: process.platform,
    arch: process.arch,
    pid: process.pid,
    argv: argv ?? process.argv.slice(2),
    cwd: process.cwd(),
    tty: {
      stdin: Boolean(process.stdin.isTTY),
      stdout: Boolean(process.stdout.isTTY),
      columns: process.stdout.columns ?? null,
    },
    envSet: Object.keys(env)
      .filter((key) => /^(ZCLAUDE_|ZAI_|ANTHROPIC_|CLAUDE_CODE_|CLAUDE_CONFIG_DIR|NO_COLOR|CI$)/u.test(key))
      .toSorted((a, b) => a.localeCompare(b)),
    logLevel: Object.keys(LEVELS).find((name) => LEVELS[name] === state.level) ?? "debug",
    categories: { include: state.include ? [...state.include] : null, exclude: [...state.exclude] },
  });
  return state.file;
}

export function logFilePath() {
  return state.enabled ? state.file : null;
}

export function isLogging(level = "trace", category = "cli") {
  if (!state.enabled || LEVELS[level] > state.level || state.exclude.has(category)) return false;
  return !state.include || state.include.has(category);
}

function emit(level, category, message, fields) {
  if (!isLogging(level, category)) return;
  state.seq += 1;
  const entry = {
    ts: new Date().toISOString(),
    t: Date.now() - state.started,
    seq: state.seq,
    level,
    cat: category,
    msg: String(message),
    ...(fields && sanitize(fields)),
  };
  state.pending.push(`${redact(JSON.stringify(entry))}\n`);
  drain();
}

export const log = Object.freeze({
  error: (category, message, fields) => emit("error", category, message, fields),
  warn: (category, message, fields) => emit("warn", category, message, fields),
  info: (category, message, fields) => emit("info", category, message, fields),
  debug: (category, message, fields) => emit("debug", category, message, fields),
  trace: (category, message, fields) => emit("trace", category, message, fields),
});

/** Parse a log file into entries; malformed lines become {raw}. */
export function readLog(path) {
  const text = readFileSync(path, "utf8");
  return text
    .split("\n")
    .filter((line) => line.trim())
    .map((line) => {
      try {
        return JSON.parse(line);
      } catch {
        return { raw: line };
      }
    });
}

/** One human-readable line per entry. */
export function formatEntry(entry) {
  if (entry.raw !== undefined) return entry.raw;
  const { ts, t, level, cat, msg, ...rest } = entry;
  delete rest.seq;
  const clock = typeof ts === "string" ? ts.slice(11, 23) : "";
  const offset = typeof t === "number" ? `+${(t / 1000).toFixed(3)}s` : "";
  const extra = Object.keys(rest).length > 0 ? ` ${JSON.stringify(rest)}` : "";
  return `${clock} ${offset.padStart(9)} ${String(level).padEnd(5)} ${String(cat).padEnd(9)} ${msg}${extra}`.trimEnd();
}
