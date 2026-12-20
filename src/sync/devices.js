// How a machine joins a vault without a passphrase: a machine already in it
// approves it.
//
//   joining machine                          a machine already in the vault
//   1. makes its device key (once)
//   2. writes request-<machine>.json         3. sees the request (its watch, or `sync approve`)
//      with its public key and a one-time        shows the same code; the person compares them
//      request id                            4. removes the request, then writes grant-<machine>.json:
//   5. opens the grant with its private key,     the vault key sealed to the request's public key
//      removes every grant and request file,
//      writes device-<machine>.json
//
// A request lives REQUEST_TTL_MS. Its grant carries the request's id and ends
// when the request would have, so a grant opens only the request it answered:
// one approval, one use, and none of it outlives the request. An expired
// request or grant is removed by whichever machine in the vault lists it. The
// joining machine can type the recovery passphrase instead while it waits.

import { randomUUID } from "node:crypto";

import { BadCiphertext, createDeviceKey, deviceCode, openFromDevice, sealToDevice } from "./crypto.js";
import { readSecret, writeSecret } from "./secrets.js";

/** How long a join request, and with it its grant, stands: long enough to walk to another machine. */
export const REQUEST_TTL_MS = 15 * 60_000;
/** How soon a waiting machine looks again for its grant, and the longest its wait comes to be. */
export const GRANT_POLL_MS = 3000;
export const GRANT_POLL_MAX_MS = 30_000;
/** How many looks in a row may miss the request before its absence is read as a refusal. */
const MISSING_TO_REFUSE = 2;

const REQUEST_FILE = /^request-(.+)\.json$/u;
const GRANT_FILE = /^grant-(.+)\.json$/u;

export const requestName = (machine) => `request-${machine}.json`;
export const grantName = (machine) => `grant-${machine}.json`;
export const deviceName = (machine) => `device-${machine}.json`;

/**
 * This machine's device key, made on first use and kept in its own secret store.
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any}} [options]
 * @returns {Promise<{publicKey: string, privateKey: string}>}
 */
export async function deviceKey(options = {}) {
  const stored = await readSecret("device", options).catch(() => null);
  if (stored) return JSON.parse(stored);
  const made = createDeviceKey();
  await writeSecret("device", JSON.stringify(made), options);
  return made;
}

/** A file's parsed body, or null when it is gone or is not JSON. */
function bodyOf(drive, file) {
  return drive
    .read(file.id)
    .then((text) => JSON.parse(text))
    .catch(() => null);
}

/** Write a file in the folder under its name, replacing one of the same name. */
async function put(drive, files, name, text) {
  const existing = files.find((file) => file.name === name);
  if (existing) await drive.update(existing.id, text);
  else await drive.create(name, text);
}

/**
 * Ask to join: publish this machine's request under a fresh request id.
 * Returns the code both screens show, the request id, and when it was made.
 * @param {object} drive
 * @param {{machine: string, label: string, publicKey: string, now?: number}} me
 */
export async function requestJoin(drive, { machine, label, publicKey, now = Date.now() }) {
  const requestId = randomUUID();
  await put(
    drive,
    await drive.list(),
    requestName(machine),
    JSON.stringify({ v: 1, machine, label, publicKey, at: now, requestId }),
  );
  return { code: deviceCode(publicKey), requestId, at: now };
}

/**
 * Remove this machine's request and grant files: after a join, and when the
 * person walks away from one. Returns how many were removed.
 * @param {object} drive
 * @param {string} machine
 * @param {Array<{id: string, name: string}> | null} [files] an earlier listing, to spare another
 */
export async function withdraw(drive, machine, files = null) {
  const listed = files ?? (await drive.list());
  const mine = listed.filter((file) => file.name === requestName(machine) || file.name === grantName(machine));
  for (const file of mine) await drive.remove(file.id).catch(() => {});
  return mine.length;
}

/**
 * The join requests standing in the vault, newest first, other than `self`'s.
 * An expired request, and an expired grant (one its machine never collected),
 * is removed as it is found.
 * @param {object} drive
 * @param {{self?: string | null, now?: number, files?: Array<{id: string, name: string}>}} [options]
 * @returns {Promise<Array<{machine: string, label: string, publicKey: string, code: string, at: number, requestId: string}>>}
 */
export async function pendingRequests(drive, { self = null, now = Date.now(), files = null } = {}) {
  const listed = files ?? (await drive.list());
  const out = [];
  for (const file of listed) {
    if (GRANT_FILE.test(file.name)) {
      const grant = await bodyOf(drive, file);
      if (typeof grant?.expiresAt !== "number" || grant.expiresAt <= now) await drive.remove(file.id).catch(() => {});
      continue;
    }
    if (!REQUEST_FILE.test(file.name) || file.name === requestName(self)) continue;
    const body = await bodyOf(drive, file);
    if (typeof body?.publicKey !== "string" || typeof body?.requestId !== "string" || now - body.at > REQUEST_TTL_MS) {
      await drive.remove(file.id).catch(() => {});
      continue;
    }
    out.push({
      machine: body.machine,
      label: body.label || body.machine,
      publicKey: body.publicKey,
      code: deviceCode(body.publicKey),
      at: Number(body.at),
      requestId: body.requestId,
    });
  }
  return out.toSorted((a, b) => b.at - a.at);
}

/**
 * Approve a request: take the request away (so it is approved once), then seal
 * the vault key to its public key. The request is read again first, and is
 * refused when it is not the one whose code was compared, or has expired.
 * @param {object} drive
 * @param {{machine: string, publicKey: string, requestId: string}} request as pendingRequests listed it
 * @param {Buffer} vaultKey
 * @param {{now?: number}} [options]
 * @returns {Promise<"granted" | "already" | "gone" | "changed" | "expired">}
 */
export async function approve(drive, request, vaultKey, { now = Date.now() } = {}) {
  const files = await drive.list();
  const name = grantName(request.machine);
  if (files.some((file) => file.name === name)) return "already";
  const asking = files.find((file) => file.name === requestName(request.machine));
  const body = asking ? await bodyOf(drive, asking) : null;
  if (!body) return "gone";
  if (body.publicKey !== request.publicKey || body.requestId !== request.requestId) return "changed";
  if (now - body.at > REQUEST_TTL_MS) {
    await drive.remove(asking.id).catch(() => {});
    return "expired";
  }
  await drive.remove(asking.id).catch(() => {});
  await put(
    drive,
    files,
    name,
    JSON.stringify({
      v: 1,
      machine: body.machine,
      requestId: body.requestId,
      at: now,
      expiresAt: body.at + REQUEST_TTL_MS,
      ...sealToDevice(vaultKey, body.publicKey, name),
    }),
  );
  return "granted";
}

/** Refuse a request: remove it, so the joining machine stops waiting for an answer that will not come. */
export async function deny(drive, machine) {
  return (await withdraw(drive, machine)) > 0;
}

/**
 * Wait for the grant of one request, opening it when it comes, and tidy up.
 * The wait doubles from `pollMs` to `maxPollMs`, and ends with the request.
 * Resolves with why it ended: "granted" (the key is in `vaultKey`), "refused"
 * (the request went with no grant for it), "expired" (the request's time ran
 * out; the request is removed) or "aborted" (`signal` fired: the passphrase
 * got there first, or the person stopped).
 * @param {object} drive
 * @param {{machine: string, device: {publicKey: string, privateKey: string}, request: {requestId: string, at: number}, signal: AbortSignal, now?: () => number, pollMs?: number, maxPollMs?: number, sleep?: (ms: number) => Promise<void>}} options
 * @returns {Promise<{vaultKey: Buffer | null, why: "granted" | "refused" | "expired" | "aborted"}>}
 */
export async function waitForGrant(
  drive,
  {
    machine,
    device,
    request,
    signal,
    now = Date.now,
    pollMs = GRANT_POLL_MS,
    maxPollMs = GRANT_POLL_MAX_MS,
    sleep = defaultSleep,
  },
) {
  const expiresAt = request.at + REQUEST_TTL_MS;
  let wait = pollMs;
  let missing = 0;
  while (!signal.aborted) {
    if (now() >= expiresAt) {
      await withdraw(drive, machine);
      return { vaultKey: null, why: "expired" };
    }
    const files = await drive.list();
    let vaultKey = null;
    // Every grant file of this machine goes, the one that opens and any a
    // second approver wrote: one approval, one use.
    const grants = files.filter((file) => file.name === grantName(machine));
    for (const grant of grants) {
      const body = await bodyOf(drive, grant);
      await drive.remove(grant.id).catch(() => {});
      if (!vaultKey && body?.v === 1 && body.requestId === request.requestId)
        vaultKey = openGrant(body, device, machine);
    }
    if (vaultKey) {
      await withdraw(drive, machine, files);
      return { vaultKey, why: "granted" };
    }
    // The approver takes the request away before it writes the grant, so one
    // look without the request says nothing yet.
    if (files.every((file) => file.name !== requestName(machine)) && (missing += 1) >= MISSING_TO_REFUSE)
      return { vaultKey: null, why: "refused" };
    await sleep(wait);
    wait = Math.min(maxPollMs, wait * 2);
  }
  return { vaultKey: null, why: "aborted" };
}

function openGrant(body, device, machine) {
  try {
    return openFromDevice(body, device.privateKey, device.publicKey, grantName(machine));
  } catch (error) {
    if (error instanceof BadCiphertext) return null;
    throw error;
  }
}

const defaultSleep = (ms) =>
  new Promise((resolve) => {
    setTimeout(resolve, ms).unref?.();
  });

/**
 * Take this machine's files out of the vault: its device record, its request
 * and grant, and with `journal` its journal. Returns how many were removed.
 * @param {object} drive
 * @param {string} machine
 * @param {{journal?: boolean, files?: Array<{id: string, name: string}> | null}} [options]
 */
export async function leaveVault(drive, machine, { journal = false, files = null } = {}) {
  const listed = files ?? (await drive.list());
  const names = new Set([
    deviceName(machine),
    requestName(machine),
    grantName(machine),
    ...(journal ? [`journal-${machine}.json`] : []),
  ]);
  const mine = listed.filter((file) => names.has(file.name));
  for (const file of mine) await drive.remove(file.id).catch(() => {});
  return mine.length;
}

/**
 * Every machine recorded in the vault: its id, label and public key, newest
 * record first. What `sync login` seals a login to.
 * @returns {Promise<Array<{machine: string, label: string, publicKey: string, at: number}>>}
 */
export async function listDevices(drive, files = null) {
  const listed = files ?? (await drive.list());
  const devices = await Promise.all(
    listed.filter((file) => file.name.startsWith("device-")).map((file) => bodyOf(drive, file)),
  );
  return devices
    .filter((one) => one?.machine && one.publicKey)
    .map(({ machine, label, publicKey, at }) => ({ machine, label: label ?? machine, publicKey, at: at ?? 0 }))
    .toSorted((a, b) => b.at - a.at);
}

/**
 * This machine's own record in the vault, put right: written under the id it
 * answers to when missing or holding another key, and the ids it once had
 * under the same device key returned, so their logins are taken as its own and
 * their records removed (forgetDevices).
 * @param {object} drive
 * @param {Array<{id: string, name: string}>} files
 * @param {{machine: string, label: string, publicKey: string}} me
 * @returns {Promise<string[]>} the former ids
 */
export async function reconcileDevice(drive, files, { machine, label, publicKey }) {
  const records = await listDevices(drive, files);
  const current = records.find((one) => one.machine === machine && one.publicKey === publicKey);
  if (!current) await publishDevice(drive, { machine, label, publicKey });
  return records.filter((one) => one.publicKey === publicKey && one.machine !== machine).map((one) => one.machine);
}

/** Remove these machines' records from the vault. */
export async function forgetDevices(drive, files, machines) {
  for (const machine of machines) {
    const file = files.find((one) => one.name === deviceName(machine));
    if (file) await drive.remove(file.id).catch(() => {});
  }
}

/** Record this machine in the vault: its label and public key, so `sync status` can name every machine. */
export async function publishDevice(drive, { machine, label, publicKey, now = Date.now() }) {
  const files = await drive.list();
  await put(drive, files, deviceName(machine), JSON.stringify({ v: 1, machine, label, publicKey, at: now }));
  await withdraw(drive, machine, files);
}
