// The vault key: how a machine comes to hold it, once.
//
// A machine that already holds the key that opens the vault keeps it. A vault
// that does not exist yet is created here, and only here: the keyring is
// uploaded, then the folder is listed, and where two first machines uploaded
// one at the same moment the keyring created first is the vault; the other
// machine removes its own and joins like any other (Drive has no create-only
// write, so a file's creation time decides). A machine without the key joins
// by approval from a machine in the vault (devices.js), or with the recovery
// passphrase while it waits.

import { createKeyring, decodeKey, keyringOpens } from "./crypto.js";
import { requestJoin, waitForGrant, withdraw } from "./devices.js";

export const KEYRING_NAME = "keyring.json";

/** Keyrings oldest first; of two made in the same instant, the lower id. */
export function oldestFirst(a, b) {
  const byTime = String(a.createdTime ?? "").localeCompare(String(b.createdTime ?? ""));
  if (byTime !== 0) return byTime;
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/**
 * Make the vault, only if nobody else just did: upload a new keyring, list the
 * folder, and keep the key only when ours is the oldest keyring there.
 * @param {object} drive
 * @param {string} passphrase the recovery passphrase, set once for the vault
 * @returns {Promise<{vaultKey: Buffer, won: boolean}>}
 */
export async function createVault(drive, passphrase) {
  const { keyring, vaultKey } = await createKeyring(passphrase);
  const id = await drive.create(KEYRING_NAME, JSON.stringify(keyring));
  const rings = (await drive.list()).filter((file) => file.name === KEYRING_NAME).toSorted(oldestFirst);
  if (rings[0]?.id === id) return { vaultKey, won: true };
  await drive.remove(id).catch(() => {});
  return { vaultKey, won: false };
}

/**
 * This machine's vault key.
 *
 *   kept       the key this machine holds opens the vault in Drive
 *   created    there was no vault; this machine made it
 *   approved   a machine in the vault approved this one's request
 *   recovered  the recovery passphrase opened the keyring
 *
 * When the machine loses the race to create the vault it joins by approval
 * only (the passphrase it typed wrapped a keyring that is gone). Resolves with
 * no key when the request was refused, ran out of time, or the signal fired;
 * in each case nothing of the request is left in the folder.
 * @param {object} drive
 * @param {object} options
 * @param {string | null} [options.stored] the vault key this machine's secret store holds, as text
 * @param {{machine: string, label: string, publicKey: string}} options.me
 * @param {{publicKey: string, privateKey: string}} options.device
 * @param {() => Promise<string>} options.askNewPassphrase
 * @param {((keyring: object, signal: AbortSignal) => Promise<Buffer | null>) | null} [options.askRecoveryPassphrase]
 * @param {(request: {code: string, requestId: string, at: number, askPassphrase: boolean}) => Promise<void>} [options.onJoin] told when the request is published
 * @param {AbortSignal | null} [options.signal]
 * @param {() => number} [options.now]
 * @param {(ms: number) => Promise<void>} [options.sleep]
 * @returns {Promise<{vaultKey: Buffer, how: "kept" | "created" | "approved" | "recovered", existed: boolean} | {vaultKey: null, why: "refused" | "expired" | "aborted", existed: boolean}>}
 *   `existed` says whether a vault was in Drive before the call; a machine that finds none, does not create it and still joins lost the race to create it
 */
export async function obtainVaultKey(drive, options) {
  const { stored = null, me, device, askNewPassphrase, askRecoveryPassphrase } = options;
  const ring = (await drive.list()).find((file) => file.name === KEYRING_NAME);
  const existed = Boolean(ring);
  if (stored && ring) {
    const key = decodeKey(stored);
    if (keyringOpens(JSON.parse(await drive.read(ring.id)), key) === true)
      return { vaultKey: key, how: "kept", existed };
  }
  let keyring;
  if (ring) keyring = JSON.parse(await drive.read(ring.id));
  else {
    const made = await createVault(drive, await askNewPassphrase());
    if (made.won) return { vaultKey: made.vaultKey, how: "created", existed: false };
    // Another machine made the vault a moment earlier; its passphrase is the one.
    const theirs = (await drive.list()).find((file) => file.name === KEYRING_NAME);
    keyring = JSON.parse(await drive.read(theirs.id));
  }
  const joined = await join(drive, {
    me,
    device,
    keyring,
    // After a lost race there is nothing the passphrase could open here.
    askPassphrase: existed ? askRecoveryPassphrase : null,
    onJoin: options.onJoin,
    signal: options.signal ?? null,
    now: options.now ?? Date.now,
    sleep: options.sleep,
  });
  return { ...joined, existed };
}

/**
 * Ask to join, then take whichever comes first: the approval or the passphrase.
 * @returns {Promise<{vaultKey: Buffer, how: "approved" | "recovered"} | {vaultKey: null, why: "refused" | "expired" | "aborted"}>}
 */
async function join(drive, { me, device, keyring, askPassphrase, onJoin, signal, now, sleep }) {
  const request = await requestJoin(drive, { ...me, now: now() });
  await onJoin?.({ ...request, askPassphrase: Boolean(askPassphrase) });
  const done = new AbortController();
  const combined = signal ? AbortSignal.any([signal, done.signal]) : done.signal;
  const granted = attempt(() =>
    waitForGrant(drive, { machine: me.machine, device, request, signal: combined, now, sleep }),
  );
  const typed = askPassphrase
    ? attempt(() => askPassphrase(keyring, combined).then((key) => ({ key, recovered: true })))
    : null;
  const racing = typed ? [granted, typed] : [granted];
  // The first way in that holds a key wins; one that ends without a key (an
  // aborted prompt, a refusal) only wins when the other has none either. A
  // failure stops the other way's wait, since the join is over.
  const first = await firstWithKey(racing, () => done.abort());
  done.abort();
  // The loser settles too (its prompt is cancelled); nothing it raises is left unhandled.
  const settled = await Promise.all(racing);
  const failure = settled.find((one) => one.error)?.error;
  if (first.key) {
    // The approval path removes its own files; the passphrase path leaves the request to be removed here.
    await withdraw(drive, me.machine);
    return { vaultKey: first.key, how: first.recovered ? "recovered" : "approved" };
  }
  if (failure || signal?.aborted) {
    await withdraw(drive, me.machine);
    if (failure) throw failure;
    return { vaultKey: null, why: "aborted" };
  }
  return { vaultKey: null, why: settled.find((one) => one.why)?.why ?? "refused" };
}

/** The first outcome that holds a key, else the last to settle; a key or a failure calls `stopOthers`. */
function firstWithKey(racing, stopOthers) {
  return new Promise((resolve) => {
    let pending = racing.length;
    const settle = (out) => {
      pending -= 1;
      if (out.key || out.error) stopOthers();
      if (pending === 0 || out.key) resolve(out);
    };
    for (const one of racing) one.then(settle).catch(() => {});
  });
}

/** Run one way in: a throw before or after a promise is one failure, settled like the rest. */
function attempt(run) {
  const no = (error) => ({ error });
  try {
    return run()
      .then((out) => (out.key !== undefined ? out : { key: out.vaultKey, why: out.why }))
      .catch(no);
  } catch (error) {
    return Promise.resolve(no(error));
  }
}

/**
 * A six-digit join code as both screens show it: "211 532". It takes the
 * code, which every caller holds; it once took a public key and turned the
 * code it was given into the code of that code, so `sync approve` and
 * `sync add` printed a number the other screen never showed (20 Dec 2026).
 * @param {string} code
 */
export function showCode(code) {
  const digits = String(code);
  return `${digits.slice(0, 3)} ${digits.slice(3)}`;
}
