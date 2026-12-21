/* eslint-disable no-promise-executor-return, prefer-destructuring, promise/catch-or-return, unicorn/no-break-in-nested-loop, unicorn/no-return-array-push, unicorn/no-unreadable-for-of-expression -- test idioms: hooks assign per-test state, fakes record calls in one line, and a timer or a global is patched by assignment */
// The sync machine (src/sync/watch.js): every (state, event) cell of its
// table, what the impossible ones do, and what it costs to run.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterEach, describe, it } from "node:test";

import { readSyncState, updateSyncState } from "../src/sync/engine.js";
import { SignedOut } from "../src/sync/google.js";
import {
  BACKOFF_MAX_MS,
  BACKOFF_MIN_MS,
  EFFECTS,
  EVENTS,
  SIGNED_OUT_MESSAGE,
  SIGNED_OUT_POLL_MS,
  STATES,
  TABLE,
  TICK_MS,
  createSyncMachine,
  eventOfWake,
  localFingerprint,
  notifyJoin,
  startSyncWatch,
} from "../src/sync/watch.js";
import { fakeDrive } from "./sync-fixtures.js";
import { isolatedEnv } from "./helpers.js";

const T0 = 1_800_000_000_000;
const MACHINE = "11111111-1111-4111-8111-111111111111";
const EMPTY_ROUND = { applied: [], pushed: [], machines: [], conflicts: [], pending: [] };

/** A record that says sync is on, in `state`, with this machine's id. */
async function recordWith(env, state, extra = {}) {
  await updateSyncState(
    () => ({
      machine: MACHINE,
      session: "session-1",
      fsm: { state, failures: 0, retryAt: null, rejected: 0 },
      pageToken: "0",
      ...extra,
    }),
    env,
  );
}

/** Wait for something that takes file reads to happen: up to two seconds. */
const until = async (done) => {
  for (let i = 0; i < 400 && !(await done()); i += 1) await new Promise((resolve) => setTimeout(resolve, 5));
  assert.ok(await done(), "it did not come to pass");
};

/** A machine over a fresh home and a fake Drive, with every cost counted. */
async function rig({ state = "idle", round = null, connect = null } = {}) {
  const dir = await mkdtemp(join(tmpdir(), "zclaude-sync-watch-"));
  const env = isolatedEnv(dir);
  await recordWith(env, state);
  const drive = fakeDrive();
  const counts = { connect: 0, round: 0, changes: [], tokens: [] };
  let clock = T0;
  const changes = drive.changes;
  drive.changes = async (token) => {
    counts.changes.push(token);
    return changes(token);
  };
  const startPageToken = drive.startPageToken;
  drive.startPageToken = async () => {
    counts.tokens.push("start");
    return startPageToken();
  };
  const steps = [];
  const machine = createSyncMachine({
    env,
    now: () => clock,
    onStep: (step) => steps.push(step),
    connectImpl:
      connect ??
      (async () => {
        counts.connect += 1;
        return { drive };
      }),
    round: async (deps) => {
      counts.round += 1;
      return round ? round(deps) : EMPTY_ROUND;
    },
  });
  return {
    dir,
    env,
    drive,
    counts,
    steps,
    machine,
    advance: (ms) => {
      clock += ms;
    },
    cleanup: () => rm(dir, { recursive: true, force: true }),
  };
}

/** Payloads that let each event's effect run without a round of its own. */
const PAYLOAD = {
  round_ok: { result: EMPTY_ROUND, pendingBefore: [] },
  round_failed: { error: new Error("Drive is unreachable") },
};

/** A machine standing in `state` as a restart would find it: connected, nothing run. */
async function at(state) {
  const r = await rig({ state });
  Object.assign(r.machine.ctx, { state, session: "session-1", machine: MACHINE, connection: { drive: r.drive } });
  return r;
}

/** tmp/sync-fsm.md section 1, as the cells that cannot happen: every other cell moves or does something. */
const IMPOSSIBLE = {
  off: ["tick", "deadline", "changed", "round_ok", "round_failed", "auth_revoked"],
  idle: ["deadline", "round_ok", "round_failed"],
  syncing: ["deadline"],
  waiting: ["changed", "round_ok", "round_failed"],
  signed_out: ["deadline", "changed", "round_ok", "round_failed"],
};

describe("the table", () => {
  it("rejects exactly the events the design says cannot happen in each state", () => {
    for (const state of STATES) {
      const empty = EVENTS.filter((event) => TABLE[state][event] === null).toSorted((a, b) => a.localeCompare(b, "en"));
      assert.deepEqual(
        empty,
        IMPOSSIBLE[state].toSorted((a, b) => a.localeCompare(b, "en")),
        state,
      );
    }
  });

  it("names the five states and the eight events, and fills every (state, event) cell", () => {
    assert.deepEqual([...STATES], ["off", "idle", "syncing", "waiting", "signed_out"]);
    assert.equal(new Set(EVENTS).size, 8);
    assert.deepEqual(
      Object.keys(TABLE).toSorted((a, b) => a.localeCompare(b, "en")),
      [...STATES].toSorted((a, b) => a.localeCompare(b, "en")),
      "a row per state",
    );
    for (const state of STATES) {
      assert.deepEqual(
        Object.keys(TABLE[state]).toSorted((a, b) => a.localeCompare(b, "en")),
        [...EVENTS].toSorted((a, b) => a.localeCompare(b, "en")),
        `${state}: a cell per event`,
      );
      for (const cell of Object.values(TABLE[state])) {
        if (cell === null) continue;
        assert.ok(STATES.includes(cell.to), `${state}: ${cell.to} is not a state`);
        if (cell.effect) assert.ok(Object.hasOwn(EFFECTS, cell.effect), `no effect named ${cell.effect}`);
      }
    }
  });

  for (const state of STATES) {
    describe(`from ${state}`, () => {
      let r;
      afterEach(async () => r?.cleanup());

      for (const event of EVENTS) {
        const cell = TABLE[state][event];
        // eslint-disable-next-line no-loop-func -- `r` is the file's per-test rig, assigned before each test runs
        it(`${event}: ${cell ? `goes to ${cell.to}` : "cannot happen, is ignored"}`, async () => {
          r = await at(state);
          await r.machine.send(event, PAYLOAD[event]);
          const after = await readSyncState(r.env);
          if (cell) {
            assert.equal(r.steps[0]?.from, state);
            assert.equal(r.steps[0]?.to, cell.to, "the cell's state is entered before its effect");
            assert.equal(after.fsm.rejected, 0);
          } else {
            assert.equal(r.machine.state, state, "the state is unchanged");
            assert.equal(r.steps.length, 0, "no effect ran");
            assert.equal(r.counts.round, 0, "no round ran");
            assert.equal(after.fsm.state, state);
            // An off machine's record belongs to `sync off`; the others count it, for `sync status`.
            assert.equal(after.fsm.rejected, state === "off" ? 0 : 1);
          }
        });
      }
    });
  }
});

describe("what the machine does", () => {
  let r;
  afterEach(async () => r?.cleanup());

  /** `send` and the record as it stands after it. */
  async function step(machine, event, payload) {
    await machine.send(event, payload);
    return readSyncState(r.env);
  }

  it("start reads the sign-in once, takes a start token when the record has none, and runs a round at once", async () => {
    r = await rig({ state: "off" });
    await updateSyncState(() => ({ pageToken: null }), r.env);
    const after = await step(r.machine, "start");
    assert.equal(r.counts.connect, 1);
    assert.equal(r.counts.round, 1);
    assert.deepEqual(r.counts.tokens, ["start"]);
    assert.equal(after.pageToken, "0");
    assert.equal(after.fsm.state, "idle");
  });

  it("start with no sign-in to read ends signed out, and the record says why", async () => {
    r = await rig({ connect: async () => null });
    const after = await step(r.machine, "start");
    assert.equal(r.machine.state, "signed_out");
    assert.equal(after.fsm.state, "signed_out");
    assert.equal(after.lastError, SIGNED_OUT_MESSAGE);
    assert.equal(r.counts.round, 0);
  });

  it("costs one authorisation per process: ticks, changes, rounds and failures never read the sign-in again", async () => {
    r = await rig();
    await step(r.machine, "start");
    for (let i = 0; i < 4; i += 1) await step(r.machine, "tick");
    r.drive.touch("journal-other.json");
    await step(r.machine, "tick");
    await step(r.machine, "changed");
    await step(r.machine, "round_failed", { error: new Error("offline") });
    assert.ok(r.counts.round >= 3);
    assert.equal(r.counts.connect, 1, "one read of the sign-in for the whole process");
  });

  it("a tick with no change in Drive and none at home asks Drive once and runs no round", async () => {
    r = await rig();
    await step(r.machine, "start");
    r.counts.round = 0;
    await step(r.machine, "tick");
    assert.equal(r.counts.round, 0);
    assert.deepEqual(r.counts.changes, ["0"]);
    assert.equal(r.machine.state, "idle");
  });

  it("takes the change token past its own push after a round, so a push costs one round and not two", async () => {
    let pushes = 0;
    r = await rig({
      round: async () => {
        if (pushes === 0) await r.drive.create(`journal-${MACHINE}.json`, "{}");
        pushes += 1;
        return { ...EMPTY_ROUND, pushed: pushes === 1 ? ["profile/a"] : [] };
      },
    });
    await step(r.machine, "start");
    assert.equal(r.counts.round, 1);
    assert.deepEqual(r.counts.changes, ["0"], "asked once, after the push, from the token the round began with");
    assert.equal((await readSyncState(r.env)).pageToken, "1");
    await step(r.machine, "tick");
    assert.equal(r.counts.round, 1, "its own push was not read as a change");
    assert.deepEqual(r.counts.changes, ["0", "1"]);
  });

  it("a change another machine made during the round is still a change: one more round", async () => {
    r = await rig({
      round: async () => {
        if (r.counts.round === 1) {
          await r.drive.create(`journal-${MACHINE}.json`, "{}");
          r.drive.touch("journal-other.json");
        }
        return { ...EMPTY_ROUND, pushed: r.counts.round === 1 ? ["profile/a"] : [] };
      },
    });
    await step(r.machine, "start");
    assert.equal(r.counts.round, 2, "the push consumed, the other machine's change still heard");
  });

  it("a failed round waits 30 s, doubling with each failure to 10 min; a tick before the deadline runs nothing", async () => {
    let failing = true;
    r = await rig({
      round: async () => {
        if (failing) throw new Error("offline");
        return EMPTY_ROUND;
      },
    });
    await step(r.machine, "start");
    r.counts.round = 0;
    const waits = [];
    for (let failure = 1; failure <= 7; failure += 1) {
      const { fsm } = await readSyncState(r.env);
      const wait = fsm.retryAt - r.machine.ctx.now();
      waits.push(wait);
      assert.equal(fsm.failures, failure);
      assert.equal(fsm.state, "waiting");
      r.advance(wait - 1000);
      const before = r.counts.round;
      await step(r.machine, "tick");
      assert.equal(r.counts.round, before, "a tick before the deadline runs nothing");
      r.advance(1000);
      await step(r.machine, "tick");
      assert.equal(r.counts.round, before + 1, "the tick at the deadline runs the round");
    }
    assert.deepEqual(
      waits.map((wait) => wait / 1000),
      [30, 60, 120, 240, 480, 600, 600],
    );
    assert.equal(r.counts.round, 7, "one round per failure");
    assert.equal(r.machine.state, "waiting");
    assert.match((await readSyncState(r.env)).lastError, /offline/u);
    failing = false;
    r.advance(waits.at(-1));
    const after = await step(r.machine, "tick");
    assert.equal(r.counts.round, 8);
    assert.equal(after.fsm.state, "idle");
    assert.equal(after.fsm.failures, 0);
    assert.equal(BACKOFF_MIN_MS, 30_000);
    assert.equal(BACKOFF_MAX_MS, 600_000);
  });

  it("a refused refresh token ends in signed_out: no more rounds and no more asks of Drive, and the record says why", async () => {
    let revoked = true;
    r = await rig({
      round: async () => {
        if (revoked) throw new SignedOut("invalid_grant");
        return EMPTY_ROUND;
      },
    });
    const after = await step(r.machine, "start");
    assert.equal(r.machine.state, "signed_out");
    assert.equal(after.fsm.state, "signed_out");
    assert.match(after.lastError, /zclaude sync on/u);
    const asked = r.counts.changes.length + r.counts.round;
    r.advance(10 * TICK_MS);
    await step(r.machine, "tick");
    await step(r.machine, "tick");
    assert.equal(r.counts.changes.length + r.counts.round, asked);
    // Signing in again is a new session: the next wake says start, and the machine goes back to idle.
    await updateSyncState(() => ({ session: "session-2" }), r.env);
    revoked = false;
    assert.equal(eventOfWake(await readSyncState(r.env), r.machine).event, "start");
    const again = await step(r.machine, "start");
    assert.equal(again.fsm.state, "idle");
  });

  it("a failure that is not the sign-in's is backed off from, never signed out for", async () => {
    r = await rig({
      round: async () => {
        throw new Error("EAI_AGAIN");
      },
    });
    const after = await step(r.machine, "start");
    assert.equal(after.fsm.state, "waiting");
    assert.equal(after.lastError, "EAI_AGAIN");
  });

  it("sign_off ends the watch, and a wake that finds the record off says sign_off", async () => {
    r = await rig();
    await step(r.machine, "start");
    let ended = false;
    r.machine.stopped.then(() => {
      ended = true;
    });
    await step(r.machine, "sign_off");
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(r.machine.state, "off");
    assert.equal(ended, true);
    await updateSyncState(() => ({ fsm: { state: "off", failures: 0, retryAt: null, rejected: 0 } }), r.env);
    assert.equal(eventOfWake(await readSyncState(r.env), r.machine).event, "sign_off");
  });

  it("resumes from the state the record left, a backoff's deadline with it; what was ignored before is still counted", async () => {
    r = await rig({ state: "waiting" });
    await updateSyncState(
      () => ({ fsm: { state: "waiting", failures: 3, retryAt: T0 + 120_000, rejected: 2 } }),
      r.env,
    );
    let wakes = 0;
    const { done } = startSyncWatch({
      env: r.env,
      now: () => T0,
      connectImpl: async () => ({ drive: r.drive }),
      round: async () => EMPTY_ROUND,
      setTimer: () => {
        wakes += 1;
        return {};
      },
      clearTimer: () => {},
    });
    await until(async () => wakes === 1);
    const after = await readSyncState(r.env);
    assert.equal(after.fsm.state, "idle", "a start is a fresh connection and a round");
    assert.equal(after.fsm.rejected, 2);
    assert.equal(wakes, 1, "one timer: the next tick");
    done.catch(() => {});
  });
});

describe("startSyncWatch", () => {
  let r;
  afterEach(async () => r?.cleanup());

  // The watch is the sync service's whole process: its timer must keep Node
  // running. An unref'd one let every round end the process (exit 13), which
  // launchd restarted in a loop (19 Dec 2026).
  it("keeps its own process alive between rounds, with a real timer", async () => {
    r = await rig();
    const watch = new URL("../src/sync/watch.js", import.meta.url).href;
    const script = `const { startSyncWatch } = await import(${JSON.stringify(watch)});
const round = async () => ({ applied: [], pushed: [], conflicts: [], tokens: { missing: [], expiring: [] } });
startSyncWatch({ env: ${JSON.stringify(r.env)}, connectImpl: async () => ({ drive: {} }), round });`;
    const child = spawn(process.execPath, ["--input-type=module", "-e", script], { stdio: "ignore" });
    const exited = new Promise((resolve) => child.on("exit", (code) => resolve(code)));
    const outcome = await Promise.race([exited, new Promise((resolve) => setTimeout(() => resolve("alive"), 1500))]);
    child.kill();
    assert.equal(outcome, "alive", `the watch process ended by itself (exit ${outcome})`);
  });

  /** The watch with its timer in the test's hands. */
  function watched() {
    const timers = [];
    const started = startSyncWatch({
      env: r.env,
      connectImpl: async () => ({ drive: r.drive }),
      round: async () => EMPTY_ROUND,
      setTimer: (fn, ms) => {
        timers.push({ fn, ms });
        return { fn };
      },
      clearTimer: () => {},
    });
    return { timers, started };
  }

  it("exits by itself when `sync off` runs in another process, at the next wake", async () => {
    r = await rig();
    const { timers, started } = watched();
    await until(() => timers.length === 1);
    assert.equal(timers[0].ms, TICK_MS, "an idle machine wakes every tick");
    await updateSyncState(
      () => ({ fsm: { state: "off", failures: 0, retryAt: null, rejected: 0 }, session: null }),
      r.env,
    );
    let ended = false;
    started.done.then(() => {
      ended = true;
    });
    timers[0].fn();
    await until(() => ended);
    assert.equal(ended, true, "the watch ended on its own, with no 60 s look for it");
    assert.equal(timers.length, 1, "and nothing was scheduled after");
  });

  it("a record left in a backoff is resumed with its deadline, not at once", async () => {
    r = await rig({ state: "waiting" });
    await updateSyncState(() => ({ fsm: { state: "waiting", failures: 2, retryAt: T0 + 60_000, rejected: 0 } }), r.env);
    const { timers, started } = watched();
    await until(() => timers.length === 1);
    assert.equal(timers[0].ms, TICK_MS, "the start ran a round; from idle it ticks");
    started.stop();
  });
});

describe("the wake of each state", () => {
  let r;
  afterEach(async () => r?.cleanup());

  it("a signed-out watch looks only at its own record, every minute, and asks Drive nothing", async () => {
    r = await rig({ state: "signed_out" });
    await updateSyncState(() => ({ fsm: { state: "signed_out", failures: 0, retryAt: null, rejected: 0 } }), r.env);
    const timers = [];
    const { stop } = startSyncWatch({
      env: r.env,
      connectImpl: async () => null,
      round: async () => EMPTY_ROUND,
      setTimer: (fn, ms) => {
        timers.push(ms);
        return {};
      },
      clearTimer: () => {},
    });
    await until(() => timers.length === 1);
    assert.equal(timers[0], SIGNED_OUT_POLL_MS);
    assert.equal(r.counts.changes.length, 0);
    stop();
  });
});

describe("what a change at home is", () => {
  let r;
  afterEach(async () => r?.cleanup());

  it("the fingerprint moves when a synced file is written, and holds when nothing is", async () => {
    r = await rig();
    const before = await localFingerprint(r.env);
    assert.equal(await localFingerprint(r.env), before);
    await writeFile(join(r.env.ZCLAUDE_HOME, "accounts.json"), "{}");
    assert.notEqual(await localFingerprint(r.env), before);
  });
});

describe("telling the person at the other machine", () => {
  it("shows a notification where there is a notifier: osascript on macOS, notify-send on Linux, nothing on Windows", () => {
    const ran = [];
    const run = (command, args) => ran.push({ command, args });
    const request = { label: "new laptop", code: "123456" };
    notifyJoin(request, { platform: "darwin", run });
    notifyJoin(request, { platform: "linux", run });
    notifyJoin(request, { platform: "win32", run });
    assert.deepEqual(
      ran.map((one) => one.command),
      ["/usr/bin/osascript", "notify-send"],
    );
    assert.match(ran[0].args[1], /new laptop asks to sync your profiles \(code 123 456\)/u);
  });
});
