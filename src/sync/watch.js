// Keeping a machine in step without anybody running `zclaude sync now`.
//
// The watch is a service of its own (service.js), run wherever sync is on,
// and it is one finite state machine, held as a table (tmp/sync-fsm.md
// section 1): five states (off, idle, syncing, waiting, signed_out) and the
// events that move between them. Code never branches on the state outside
// TABLE; a cell says the next state and names an effect, and an effect
// returns the next event or null. Every (state, event) cell is filled: one
// that cannot happen is null, and is logged, counted and ignored when it
// comes. The state is in state.json before an effect starts, so a crash
// resumes from a named state, and time enters only as events (tick,
// deadline), so tests drive every wait.
//
// Cost: one Google authorisation per process (the sign-in is read once and
// its access token held), one small `changes` call per tick, a round only
// when something changed, and the Drive change token is taken after a round
// that pushed, so a push does not cause a second one. Nothing runs while
// sync is off: the watch exits.

import { execFile } from "node:child_process";
import { stat } from "node:fs/promises";
import { dirname, join } from "node:path";

import { accountsPath } from "../active.js";
import { log } from "../logger.js";
import { listRegistered, registryPath } from "../profiles/registry.js";
import { routerConfigPath } from "../router/config.js";
import { connect } from "./connect.js";
import { readSyncState, syncRound, updateSyncState } from "./engine.js";
import { SignedOut } from "./google.js";
import { changeMarkPath } from "./secrets.js";

export const STATES = Object.freeze(["off", "idle", "syncing", "waiting", "signed_out"]);
export const EVENTS = Object.freeze([
  "start",
  "tick",
  "deadline",
  "changed",
  "round_ok",
  "round_failed",
  "auth_revoked",
  "sign_off",
]);

/** How often a machine checks: a change made on one machine reaches the others within this. */
export const TICK_MS = 30_000;
/** The wait after a failure, doubling to BACKOFF_MAX_MS, so an offline machine asks Drive a few times an hour at most. */
export const BACKOFF_MIN_MS = 30_000;
export const BACKOFF_MAX_MS = 600_000;
/** How often a signed-out watch looks at the record, for `sync on` or `sync off`; it asks Drive nothing. */
export const SIGNED_OUT_POLL_MS = 60_000;
/** What `zclaude sync status` and the editor say when Google no longer accepts the sign-in. */
export const SIGNED_OUT_MESSAGE =
  "Google no longer accepts this machine's sign-in, so it cannot sync. Run `zclaude sync on` to sign in again.";

/**
 * The machine. A cell is { to, effect } or { to }; null is a transition that
 * cannot happen.
 *
 *   start        the watch begins, or `sync on` ran again: connect, then a round
 *   tick         the timer fired: in idle, look for a change; in waiting, test the deadline
 *   deadline     the backoff ended: a round
 *   changed      something changed here or in Drive: a round
 *   round_ok     a round ended: take the change token past its own push
 *   round_failed a round or a look threw: back off
 *   auth_revoked Google refused the refresh token, or there is no sign-in: stop asking
 *   sign_off     `sync off` ran: the watch ends
 */
export const TABLE = Object.freeze({
  off: {
    start: { to: "idle", effect: "open" },
    sign_off: { to: "off" },
    tick: null,
    deadline: null,
    changed: null,
    round_ok: null,
    round_failed: null,
    auth_revoked: null,
  },
  idle: {
    start: { to: "idle", effect: "open" },
    tick: { to: "idle", effect: "look" },
    changed: { to: "syncing", effect: "runRound" },
    auth_revoked: { to: "signed_out", effect: "saySignedOut" },
    sign_off: { to: "off", effect: "forget" },
    deadline: null,
    round_ok: null,
    round_failed: null,
  },
  syncing: {
    start: { to: "idle", effect: "open" },
    tick: { to: "syncing", effect: "runRound" },
    changed: { to: "syncing", effect: "runRound" },
    round_ok: { to: "idle", effect: "takeToken" },
    round_failed: { to: "waiting", effect: "noteFailure" },
    auth_revoked: { to: "signed_out", effect: "saySignedOut" },
    sign_off: { to: "off", effect: "forget" },
    deadline: null,
  },
  waiting: {
    start: { to: "idle", effect: "open" },
    tick: { to: "waiting", effect: "backoffGate" },
    deadline: { to: "syncing", effect: "runRound" },
    auth_revoked: { to: "signed_out", effect: "saySignedOut" },
    sign_off: { to: "off", effect: "forget" },
    changed: null,
    round_ok: null,
    round_failed: null,
  },
  signed_out: {
    start: { to: "idle", effect: "open" },
    tick: { to: "signed_out" },
    auth_revoked: { to: "signed_out" },
    sign_off: { to: "off", effect: "forget" },
    deadline: null,
    changed: null,
    round_ok: null,
    round_failed: null,
  },
});

/** How long until the next wake in each state; null, never (a round is in flight, or the watch is off). */
const WAKE_MS = Object.freeze({
  off: () => null,
  idle: ({ everyMs }) => everyMs,
  syncing: () => null,
  waiting: ({ now, retryAt }) => Math.max(0, retryAt - now()),
  signed_out: () => SIGNED_OUT_POLL_MS,
});

const mtime = (path) =>
  stat(path)
    .then((info) => info.mtimeMs)
    .catch(() => 0);

/**
 * A system notification that a machine asks to join, so the person at the new
 * machine does not wait on someone who never looks at a terminal. Best effort:
 * where there is no notifier, `sync status` and the editor still show it.
 */
export function notifyJoin({ label, code }, { platform = process.platform, run = execFile } = {}) {
  const text = `${label} asks to sync your profiles (code ${code.slice(0, 3)} ${code.slice(3)}). Approve in VS Code or run: zclaude sync approve`;
  const quoted = JSON.stringify(text);
  if (platform === "darwin")
    run("/usr/bin/osascript", ["-e", `display notification ${quoted} with title "zclaude"`], () => {});
  else if (platform === "linux") run("notify-send", ["zclaude", text], () => {});
}

/** The times of everything a local change to synced state writes. */
export async function localFingerprint(env = process.env) {
  const paths = [registryPath(env), accountsPath(env), routerConfigPath(env), changeMarkPath(env)];
  const profiles = await listRegistered(env).catch(() => []);
  for (const record of profiles) {
    if (record.provider === "zai" && record.dir) paths.push(join(dirname(record.dir), "zai-profile.json"));
  }
  const times = await Promise.all(paths.map(mtime));
  return times.join(",");
}

const isOwnFile = (ctx, name) => name === `journal-${ctx.machine}.json` || name === `device-${ctx.machine}.json`;

/**
 * Write the machine's state and `fields` into the record, unless another
 * process ended this watch's say over it in the meantime (`sync off`, or a
 * `sync on` with a new session): then that process has the last word and the
 * watch only reads.
 */
async function persist(ctx, fields = {}) {
  const latest = await readSyncState(ctx.env);
  if (ctx.session !== null && (latest.session !== ctx.session || latest.fsm.state === "off")) return false;
  ctx.rejected ??= latest.fsm.rejected;
  await updateSyncState(
    () => ({
      ...fields,
      fsm: { state: ctx.state, failures: ctx.failures, retryAt: ctx.retryAt, rejected: ctx.rejected },
    }),
    ctx.env,
  );
  ctx.dirty = false;
  return true;
}

/** The named effects. Each returns the next event, or null. */
export const EFFECTS = Object.freeze({
  /** Read the sign-in once and hold it; make sure a round follows. */
  async open(ctx) {
    const state = await readSyncState(ctx.env);
    ctx.session = state.session;
    ctx.machine = state.machine;
    ctx.connection = await ctx.connectImpl(ctx.env);
    if (!ctx.connection) return { event: "auth_revoked" };
    ctx.failures = 0;
    ctx.retryAt = null;
    ctx.dirty = true;
    if (!state.pageToken) await persist(ctx, { pageToken: await ctx.connection.drive.startPageToken() });
    return { event: "changed" };
  },

  /** Ask Drive what changed since the last look, and compare the local files' times. */
  async look(ctx) {
    const state = await readSyncState(ctx.env);
    const changes = await ctx.connection.drive.changes(state.pageToken);
    const fingerprint = await localFingerprint(ctx.env);
    await persist(ctx, { pageToken: changes.pageToken, fingerprint });
    return changes.names.length > 0 || fingerprint !== state.fingerprint ? { event: "changed" } : null;
  },

  /** One round. Its result comes back as round_ok; a throw is turned into round_failed by the driver. */
  async runRound(ctx) {
    const before = await readSyncState(ctx.env);
    const result = await ctx.round({ drive: ctx.connection.drive, env: ctx.env });
    return { event: "round_ok", payload: { result, pendingBefore: before.pending } };
  },

  /**
   * After a round that pushed, take the change token past the push, so the
   * watch's own write is not read as a change. A change to another machine's
   * file that landed during the round is still a change: one more round.
   */
  async takeToken(ctx, { result, pendingBefore }) {
    let foreign = false;
    if (result.pushed.length > 0) {
      const token = (await readSyncState(ctx.env)).pageToken;
      const changes = await ctx.connection.drive.changes(token);
      foreign = changes.names.some((name) => !isOwnFile(ctx, name));
      await persist(ctx, { pageToken: changes.pageToken });
    }
    // What the round itself wrote here is not a change made since.
    await persist(ctx, { fingerprint: await localFingerprint(ctx.env) });
    const known = new Set(pendingBefore.map((one) => one.machine));
    for (const request of result.pending) if (!known.has(request.machine)) notifyJoin(request);
    ctx.failures = 0;
    ctx.retryAt = null;
    ctx.dirty = true;
    return foreign ? { event: "changed" } : null;
  },

  /** Record the failure and its backoff; a refused refresh token ends the asking. */
  async noteFailure(ctx, { error }) {
    ctx.failures += 1;
    const wait = Math.min(BACKOFF_MAX_MS, BACKOFF_MIN_MS * 2 ** (ctx.failures - 1));
    ctx.retryAt = ctx.now() + wait;
    ctx.dirty = true;
    await persist(ctx, { lastError: error.message });
    log.warn("sync", "round failed; backing off", { error, waitMs: wait });
    return error instanceof SignedOut ? { event: "auth_revoked" } : null;
  },

  /** Whether the backoff is over. */
  backoffGate(ctx) {
    return ctx.now() >= ctx.retryAt ? { event: "deadline" } : null;
  },

  /** Say why nothing more will be asked of Drive until the person signs in again. */
  async saySignedOut(ctx, payload) {
    ctx.connection = null;
    ctx.failures = 0;
    ctx.retryAt = null;
    ctx.dirty = true;
    await persist(ctx, { lastError: payload?.error?.message ?? SIGNED_OUT_MESSAGE });
    log.warn("sync", "signed out; no more rounds until `zclaude sync on`");
    return null;
  },

  /** Nothing is kept to forget: `sync off` took the sign-in and the key. */
  forget(ctx) {
    ctx.connection = null;
    ctx.settleDone();
    return null;
  },
});

/**
 * The machine on this machine's record. `send` queues an event; events are
 * stepped one at a time, in order, and each step's effect finishes before the
 * next event is read.
 * @param {{env?: NodeJS.ProcessEnv, connectImpl?: Function, round?: Function, now?: () => number, onStep?: Function}} [deps]
 *   onStep: told of every cell taken, { from, event, to }, before its effect runs
 */
export function createSyncMachine({
  env = process.env,
  connectImpl = connect,
  round = syncRound,
  now = Date.now,
  onStep = null,
} = {}) {
  const ctx = {
    env,
    connectImpl,
    round,
    now,
    onStep,
    connection: null,
    session: null,
    machine: null,
    failures: 0,
    retryAt: null,
    rejected: null,
    dirty: false,
    state: "off",
    queue: [],
    running: false,
    /** @type {(value?: unknown) => void} */
    settleDone: () => {},
  };
  const stopped = new Promise((resolve) => {
    ctx.settleDone = resolve;
  });

  /** One (state, event) cell. */
  async function step(event, payload) {
    const cell = TABLE[ctx.state][event];
    if (!cell) {
      ctx.rejected = (ctx.rejected ?? 0) + 1;
      ctx.dirty = true;
      log.warn("sync", "an event that cannot happen in this state was ignored", { state: ctx.state, event });
      return null;
    }
    ctx.onStep?.({ from: ctx.state, event, to: cell.to });
    if (cell.to !== ctx.state) {
      ctx.state = cell.to;
      ctx.dirty = true;
      await persist(ctx);
    }
    return cell.effect ? EFFECTS[cell.effect](ctx, payload) : null;
  }

  async function drain() {
    if (ctx.running) return;
    ctx.running = true;
    try {
      while (ctx.queue.length > 0) {
        const { event, payload } = ctx.queue.shift();
        let next;
        try {
          next = await step(event, payload);
        } catch (error) {
          next = { event: "round_failed", payload: { error } };
        }
        if (next) ctx.queue.unshift(next);
        if (ctx.dirty) await persist(ctx);
      }
    } finally {
      ctx.running = false;
    }
  }

  return {
    ctx,
    stopped,
    get state() {
      return ctx.state;
    },
    /** Queue an event and step until no event is owed. Resolves when the queue is empty. */
    send(event, payload) {
      ctx.queue.push({ event, payload });
      return drain();
    },
  };
}

/** Which event a wake means, read from the record another process may have changed. */
export function eventOfWake(record, machine) {
  if (record.fsm.state === "off") return { event: "sign_off" };
  if (record.session !== machine.ctx.session) return { event: "start" };
  return { event: "tick" };
}

/**
 * Run the watch until sync is turned off. The record decides where it
 * resumes: a state it left (a crash in a round, a backoff under way) is kept.
 * Returns the stop function and `done`, which resolves once the machine is off.
 * @param {{env?: NodeJS.ProcessEnv, everyMs?: number, connectImpl?: Function, round?: Function, now?: () => number, setTimer?: Function, clearTimer?: Function}} [options]
 */
export function startSyncWatch({
  env = process.env,
  everyMs = TICK_MS,
  connectImpl = connect,
  round = syncRound,
  now = Date.now,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
} = {}) {
  const machine = createSyncMachine({ env, connectImpl, round, now });
  const { ctx } = machine;
  let timer = null;
  let stopped = false;

  const schedule = () => {
    const delay = WAKE_MS[ctx.state]({ everyMs, now, retryAt: ctx.retryAt });
    if (stopped || delay === null) return;
    // Not unref'd: in the sync service this timer is the only thing alive, and
    // an unref'd one let Node end the process after every round (exit 13,
    // "unsettled top-level await"), which launchd then restarted in a loop.
    timer = setTimer(() => {
      timer = null;
      wake();
    }, delay);
  };
  const wake = async () => {
    const record = await readSyncState(env).catch(() => null);
    await machine.send(record ? eventOfWake(record, machine).event : "tick");
    schedule();
  };
  const stop = () => {
    stopped = true;
    if (timer) clearTimer(timer);
  };

  machine.stopped.then(stop).catch(() => {});
  (async () => {
    const record = await readSyncState(env);
    // Resume where the record left off: a backoff keeps its deadline; a crash in a round starts afresh.
    ctx.state = record.fsm.state;
    ctx.failures = record.fsm.failures;
    ctx.retryAt = record.fsm.retryAt;
    ctx.rejected = record.fsm.rejected;
    await machine.send("start");
    schedule();
  })();
  return { stop, done: machine.stopped };
}
