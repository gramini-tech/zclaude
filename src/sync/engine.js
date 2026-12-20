// One sync round: read every machine's journal from Drive, reconcile with this
// machine's state, apply what changed elsewhere, record what changed here, and
// upload this machine's journal when it moved.
//
// Reconciling a key is the merge table of tmp/sync-fsm.md section 2, `decide`
// below: a total function of what the vault holds, what this machine holds
// and what this machine last agreed on. It applies a value, a deletion, pushes
// this machine's change, moves a same-named profile of another account aside
// (a join only), or does nothing.

import { createHash, randomUUID } from "node:crypto";
import { hostname } from "node:os";
import { join } from "node:path";
import { mkdir, readFile, writeFile } from "node:fs/promises";

import { acquire } from "../credentials/locks.js";
import { log } from "../logger.js";
import { readJson, writeJsonAtomic } from "../store.js";
import { decodeKey, keyringOpens } from "./crypto.js";
import { compact, createClock, emptyJournal, journalName, merge, openJournal, record, sealJournal } from "./journal.js";
import { syncDir, syncStatePath } from "./paths.js";
import { readSecret } from "./secrets.js";
import { apply, moveAside, snapshot } from "./state.js";
import { deviceKey, forgetDevices, listDevices, pendingRequests, reconcileDevice } from "./devices.js";
import { receiveLogins, writeProfileLogin } from "./remote-login.js";
import { getRegistered } from "../profiles/registry.js";
import { KEYRING_NAME } from "./vault.js";

/** The watch's machine (watch.js) is in one of these; `off` and `signed_out` run no rounds. */
const FSM_STATES = Object.freeze(["off", "idle", "syncing", "waiting", "signed_out"]);
const RUNNING = new Set(["idle", "syncing", "waiting"]);

/** The order keys are applied in: a profile exists before its credential, and pins and the active account come last. */
const ORDER = ["profile", "secret", "router", "active", "pin"];
const rankOf = (key) => {
  const index = ORDER.indexOf(key.split("/", 1)[0]);
  return index === -1 ? ORDER.length : index;
};

/** A stable hash of a JSON value: keys sorted, so equal values hash equal whatever order they were built in. */
export function hashOf(value) {
  const canonical = (item) => {
    if (Array.isArray(item)) return item.map(canonical);
    if (item && typeof item === "object") {
      return Object.fromEntries(
        Object.keys(item)
          .toSorted((a, b) => a.localeCompare(b, "en"))
          .map((key) => [key, canonical(item[key])]),
      );
    }
    return item ?? null;
  };
  return createHash("sha256")
    .update(JSON.stringify(canonical(value ?? null)))
    .digest("base64url");
}

/**
 * This machine's sync record, as state.json holds it. `fsm` is the watch's
 * machine (watch.js); `session` changes at every `sync on`, which is how a
 * running watch knows it was turned on again.
 * @typedef {{machine: string, label: string, email: string | null, session: string | null, fsm: {state: string, failures: number, retryAt: number | null, rejected: number}, pageToken: string | null, clock: any, applied: Record<string, {h: any, hash: string}>, lastSync: string | null, lastError: string | null, fingerprint: string | null, pending: Array<{machine: string, label: string, code: string, at: number}>, devices: Array<{machine: string, label: string, at: number}>}} SyncState
 */
const freshFsm = () => ({ state: "off", failures: 0, retryAt: null, rejected: 0 });

/** Whether a sync record says its machine is syncing: in a state that runs rounds. */
export const isOn = (state) => RUNNING.has(state.fsm.state);

export { freshFsm };

/** The watch's record as stored, with what is missing or unreadable read as its default. */
function fsmOf(stored) {
  const fsm = stored && typeof stored === "object" ? stored : {};
  return {
    state: FSM_STATES.includes(fsm.state) ? fsm.state : "off",
    failures: Number(fsm.failures) || 0,
    retryAt: fsm.retryAt ?? null,
    rejected: Number(fsm.rejected) || 0,
  };
}

/**
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {Promise<SyncState>}
 */
export async function readSyncState(env = process.env) {
  const stored = (await readJson(syncStatePath(env))) ?? {};
  if (typeof stored.machine !== "string") {
    // Made once and kept at once. Made on every read instead, `sync on` published its device record
    // under one id and saved another, and every other machine then addressed it by an id it did not
    // answer to (the mini and this machine, 19 Dec 2026).
    stored.machine = randomUUID();
    await writeSyncState(stored, env);
  }
  return {
    machine: stored.machine,
    label: typeof stored.label === "string" ? stored.label : hostname(),
    email: stored.email ?? null,
    session: stored.session ?? null,
    fsm: fsmOf(stored.fsm),
    pageToken: stored.pageToken ?? null,
    clock: stored.clock ?? null,
    applied: stored.applied && typeof stored.applied === "object" ? stored.applied : {},
    lastSync: stored.lastSync ?? null,
    lastError: stored.lastError ?? null,
    fingerprint: stored.fingerprint ?? null,
    pending: Array.isArray(stored.pending) ? stored.pending : [],
    devices: Array.isArray(stored.devices) ? stored.devices : [],
  };
}

async function writeSyncState(state, env = process.env) {
  await mkdir(syncDir(env), { recursive: true, mode: 0o700 });
  await writeJsonAtomic(syncStatePath(env), state, { mode: 0o600 });
}

/**
 * Change part of the sync record: read, patch, write. Every writer of the
 * record goes through here, so two of them (the watch, a `sync now`, a
 * `sync off`) each keep what the other wrote.
 * @param {(state: SyncState) => object} patch
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {Promise<SyncState>} what was written
 */
export async function updateSyncState(patch, env = process.env) {
  const state = await readSyncState(env);
  const next = { ...state, ...patch(state) };
  await writeSyncState(next, env);
  return next;
}

/** This machine's own journal, kept here encrypted as uploaded, so it never depends on reading Drive back. */
export const ownJournalPath = (env = process.env) => join(syncDir(env), "journal.json");

async function readOwnJournal(state, vaultKey, env) {
  const text = await readFile(ownJournalPath(env), "utf8").catch(() => null);
  if (!text) return emptyJournal(state.machine, state.label);
  return openJournal(text, vaultKey);
}

/** The vault in Drive was made again under another key, and this machine still holds the old one. */
export class WrongVaultKey extends Error {
  constructor() {
    super(
      "The vault in Drive was made again, and this machine's key does not open it. Run `zclaude sync off`, then `zclaude sync on` to join the new one.",
    );
    this.name = "WrongVaultKey";
  }
}

/**
 * Every other machine's journal in the vault. One that does not open (a torn
 * upload) is skipped and named, so the others still sync; when none opens and
 * the keyring says this machine's key is not the vault's, the vault was erased
 * and made again, which is said instead.
 */
async function pullJournals(drive, files, state, vaultKey) {
  const others = files.filter(
    (file) => /^journal-.+\.json$/u.test(file.name) && file.name !== journalName(state.machine),
  );
  // Every journal is fetched at once: the round waits on Drive's latency once, not once per machine.
  const opened = await Promise.all(
    others.map(async (file) => {
      try {
        return openJournal(await drive.read(file.id), vaultKey);
      } catch (error) {
        log.warn("sync", "a journal could not be read; skipped", { file: file.name, error });
        return null;
      }
    }),
  );
  const journals = opened.filter(Boolean);
  const unopened = opened.length - journals.length;
  const ring = files.find((file) => file.name === KEYRING_NAME);
  if (ring && unopened > 0 && unopened === others.length) {
    const keyring = JSON.parse(await drive.read(ring.id));
    if (keyringOpens(keyring, vaultKey) === false) throw new WrongVaultKey();
  }
  return journals;
}

/**
 * Who a profile value belongs to, where that can be told: a Claude account's
 * uuid and organisation, a Z.ai account's email (which travels with its key,
 * so it is `secret`, the profile's synced credential), a model server's
 * address and model. Null when it cannot be told.
 * @param {unknown} value a profile/<name> value
 * @param {unknown} [secret] its secret/<name> value
 */
export function profileIdentity(value, secret) {
  if (!value || typeof value !== "object") return null;
  const profile = /** @type {Record<string, any>} */ (value);
  if (profile.provider === "vllm") return `${profile.url ?? ""}|${profile.model?.id ?? ""}`;
  if (profile.provider === "zai") {
    const email = secret && typeof secret === "object" ? /** @type {any} */ (secret).email : "";
    return email ? `zai:${email}` : null;
  }
  const { account } = profile;
  return account?.accountUuid ? `${account.accountUuid}|${account.organizationUuid ?? ""}` : null;
}

/** Whether two profile values are the same account's: by identity where both have one, else by provider and address. */
function sameAccount(mine, mineSecret, theirs, theirsSecret) {
  const ours = profileIdentity(mine, mineSecret);
  const theirsIdentity = profileIdentity(theirs, theirsSecret);
  if (ours && theirsIdentity) return ours === theirsIdentity;
  const address = (value) => (value && typeof value === "object" ? `${value.provider ?? ""}|${value.url ?? ""}` : "");
  return address(mine) === address(theirs);
}

const sameStamp = (a, b) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/**
 * What to do with one key, as a total function of three inputs (tmp/sync-fsm.md
 * section 2): `winner`, the newest write in the vault (null: no machine wrote
 * the key; its value null: a deletion); `mine`, this machine's value (null:
 * absent); `agreed`, what this machine last agreed for the key (null: never,
 * which makes this round a join for it).
 *
 *   agree   both hold the same value          apply   take the winner here (null deletes)
 *   push    write this machine's value        rename  join, same profile name, another account:
 *   null    nothing to do                             move this one aside, then take the winner
 *
 * For a profile, `mineSecret` and `winnerSecret` are the account's synced
 * credentials, where a Z.ai profile's identity (its email) is read.
 * @returns {"agree" | "apply" | "push" | "rename" | null}
 */
export function decide({ key = "", winner, mine, agreed, mineSecret = null, winnerSecret = null }) {
  // Nothing held here, and nothing or a deletion in the vault: nothing to do.
  if (mine === null && (winner === null || winner.value === null)) return null;
  if (winner && hashOf(winner.value) === hashOf(mine)) {
    return agreed && sameStamp(winner.h, agreed.h) && agreed.hash === hashOf(mine) ? null : "agree";
  }
  // Held here and absent from the vault: this machine's value is the only one.
  if (winner === null) return "push";
  if (agreed === null) return decideJoin({ key, winner, mine, mineSecret, winnerSecret });
  const remoteChanged = winner !== null && !sameStamp(winner.h, agreed.h);
  const localChanged = hashOf(mine) !== agreed.hash;
  if (!remoteChanged) return localChanged ? "push" : null;
  if (!localChanged) return "apply";
  // Both changed since they last agreed. The change made here wins, except a
  // deletion here against an edit elsewhere: the edit is the newer intent.
  return mine === null && winner.value !== null ? "apply" : "push";
}

/** A key this machine has never agreed on: what joining it means. */
function decideJoin({ key, winner, mine, mineSecret, winnerSecret }) {
  if (mine === null) return winner.value === null ? null : "apply";
  // A deletion this machine never saw does not reach a value it holds: an
  // unrelated profile of the same name is not the one deleted elsewhere.
  if (winner.value === null) return "push";
  if (key.startsWith("profile/") && !sameAccount(mine, mineSecret, winner.value, winnerSecret)) return "rename";
  // Otherwise the vault's state is what joining asks for.
  return "apply";
}

/**
 * Do what `decide` says for one key, recording it in the round: the agreed
 * value and stamp, what was applied here, and what this machine wrote.
 */
async function settleKey(round, key, winner, mine) {
  const agreed = round.applied[key] ?? null;
  const name = key.slice(`${key.split("/", 1)[0]}/`.length);
  const action = decide({
    key,
    winner,
    mine,
    agreed,
    mineSecret: mine ? round.local.get(`secret/${name}`) : null,
    winnerSecret: winner?.value ? round.view.get(`secret/${name}`)?.value : null,
  });
  if (action === "rename") {
    // Keep both: this machine's profile moves aside (its directory and login go
    // with it) and is pushed under its new name next round; the vault's takes the name.
    const moved = await moveAside(name, round.state.label, round.context);
    round.outcome.applied.push(`${name} here was another account; kept as ${moved}`);
    const what = await apply(key, winner.value, round.context);
    round.applied[key] = { h: winner.h, hash: hashOf(winner.value) };
    round.outcome.applied.push(`${what} (from ${machineLabel(winner.machine, round.journals, round.state)})`);
    return;
  }
  if (action === "agree") {
    round.applied[key] = { h: winner.h, hash: hashOf(mine) };
    return;
  }
  if (action === "apply") {
    const what = await apply(key, winner.value, round.context);
    round.applied[key] = { h: winner.h, hash: hashOf(winner.value) };
    round.outcome.applied.push(`${what} (from ${machineLabel(winner.machine, round.journals, round.state)})`);
    return;
  }
  if (action !== "push") return;
  if (winner && agreed && JSON.stringify(winner.h) !== JSON.stringify(agreed.h)) round.outcome.conflicts.push(key);
  const stamp = round.clock.tick(round.now());
  round.own = record(round.own, key, mine, stamp);
  round.applied[key] = { h: stamp, hash: hashOf(mine) };
  round.outcome.pushed.push(key);
}

/** Upload this machine's journal and keep the same bytes here. */
async function pushJournal({ drive, files, own, vaultKey, env, now }) {
  const text = sealJournal(compact(own, now), vaultKey);
  const mineFile = files.find((file) => file.name === journalName(own.machine));
  if (mineFile) await drive.update(mineFile.id, text);
  else await drive.create(journalName(own.machine), text);
  await writeFile(ownJournalPath(env), text, { mode: 0o600 });
}

/**
 * Run one round.
 * @param {{drive: ReturnType<typeof import("./google.js").createDrive>, env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: Function, now?: () => number, vaultKey?: Buffer}} deps
 * @returns {Promise<{applied: string[], pushed: string[], machines: string[], conflicts: string[], pending: Array<{machine: string, label: string, code: string, at: number}>}>}
 */
export async function syncRound({
  drive,
  env = process.env,
  platform = process.platform,
  security,
  now = Date.now,
  vaultKey: given,
}) {
  await mkdir(syncDir(env), { recursive: true, mode: 0o700 });
  const release = await acquire(join(syncDir(env), "lock"), { staleMs: 120_000, timeoutMs: 30_000 });
  try {
    const state = await readSyncState(env);
    const vaultKey = given ?? decodeKey((await readSecret("vault", { env, platform, security })) ?? "");
    const clock = createClock(state.machine, state.clock);
    const files = await drive.list();
    const journals = await pullJournals(drive, files, state, vaultKey);
    const ownBefore = await readOwnJournal(state, vaultKey, env);
    const view = merge([...journals, ownBefore]);
    for (const winner of view.values()) clock.observe(winner.h);

    const local = await snapshot({ env, platform, security });
    const keys = [...new Set([...view.keys(), ...local.keys()])].toSorted((a, b) => rankOf(a) - rankOf(b));
    const round = {
      applied: { ...state.applied },
      outcome: { applied: [], pushed: [], conflicts: [] },
      own: ownBefore,
      clock,
      journals,
      state,
      view,
      local,
      context: { env, platform, security },
      now,
    };
    for (const key of keys) {
      await settleKey(round, key, view.get(key) ?? null, local.has(key) ? local.get(key) : null);
    }
    const { applied, outcome, own } = round;

    if (outcome.pushed.length > 0) await pushJournal({ drive, files, own, vaultKey, env, now: now() });
    // Machines asking to join, for `sync status`, the editor and the watch's notice.
    const pending = (await pendingRequests(drive, { self: state.machine, files, now: now() })).map(
      ({ machine, label, code, at }) => ({ machine, label, code, at }),
    );
    // Logins another machine signed in for this one (remote-login.js): installed
    // as the profile's own, each removed from the vault once handled.
    const device = await deviceKey({ env, platform, security });
    // This machine's record in the vault under the id it answers to, and the ids it once had under the
    // same device key, whose logins are still its own; those records go once their logins are taken.
    const former = await reconcileDevice(drive, files, {
      machine: state.machine,
      label: state.label,
      publicKey: device.publicKey,
    });
    const received = await receiveLogins(drive, {
      files,
      machine: state.machine,
      former,
      device,
      now: now(),
      getRecord: (name) => getRegistered(name, env),
      install: (profile, blob, { replace }) => writeProfileLogin(profile, blob, { env, platform, security, replace }),
    });
    for (const name of received.installed) outcome.applied.push(`${name}: signed in from another machine`);
    for (const one of received.failed) log.warn("sync", "a login for this machine was not installed", one);
    if (former.length > 0) await forgetDevices(drive, files, former);
    // The machines in the vault, for `sync login` and the editor to offer by name.
    const devices = (await listDevices(drive, files)).map(({ machine, label, at }) => ({ machine, label, at }));
    if (outcome.conflicts.length > 0) {
      log.warn("sync", "changed here and elsewhere; this machine's change kept", { keys: outcome.conflicts });
    }
    await updateSyncState(
      (latest) => ({
        ...latest,
        clock: clock.last(),
        applied,
        pending,
        devices,
        lastSync: new Date(now()).toISOString(),
        lastError: null,
      }),
      env,
    );
    const machines = [state.label, ...journals.map((journal) => journal.label || journal.machine)];
    log.info("sync", "round done", {
      applied: outcome.applied.length,
      pushed: outcome.pushed.length,
      machines: machines.length,
    });
    return { ...outcome, machines, pending };
  } finally {
    await release();
  }
}

function machineLabel(machine, journals, state) {
  if (machine === state.machine) return "this machine";
  const journal = journals.find((one) => one.machine === machine);
  return journal?.label || machine.slice(0, 8);
}
