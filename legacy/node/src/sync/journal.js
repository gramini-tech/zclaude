// The sync journal: how several machines keep one state without a server.
//
// Each machine writes only its own file in the Drive folder, so two machines
// never write the same file and there is nothing to lock or compare-and-swap.
// A file holds that machine's latest write to each key, stamped with a hybrid
// logical clock (wall time, a counter, the machine's id). Every machine reads
// every file and keeps, per key, the write with the largest stamp, so all of
// them arrive at the same state whatever order the files were read in. A
// deletion is a write of null (a tombstone), so it spreads like any change, and
// is forgotten after TOMBSTONE_DAYS, by which time every machine has seen it.
//
// Wall clocks disagree between machines; the counter and the max-with-seen rule
// keep stamps moving forward on each machine even when its clock is behind, so a
// change made after seeing another always outranks it.

import { open, seal } from "./crypto.js";

/** How long a deletion is kept: long enough for a machine that was off for a quarter to see it. */
export const TOMBSTONE_DAYS = 90;
const DAY_MS = 86_400_000;

/**
 * @typedef {readonly [number, number, string]} Stamp wall ms, counter, machine id
 * @typedef {{h: Stamp, value: unknown}} Entry
 * @typedef {{v: 1, machine: string, label: string, updatedAt: string, entries: Record<string, Entry>}} Journal
 */

/** Order two stamps: negative when a is older. Machine ids break ties, so two stamps are never equal across machines. */
export function compareStamps(a, b) {
  if (a[0] !== b[0]) return a[0] - b[0];
  if (a[1] !== b[1]) return a[1] - b[1];
  return a[2] < b[2] ? -1 : a[2] > b[2] ? 1 : 0;
}

/**
 * A machine's clock: the next stamp is never older than the last one it issued
 * or the newest one it has seen from anywhere.
 * @param {string} machine
 * @param {Stamp | null} [last]
 */
export function createClock(machine, last = null) {
  let latest = last ?? [0, 0, machine];
  return {
    /** A stamp for a write made now. */
    tick(now = Date.now()) {
      const wall = Math.max(now, latest[0]);
      latest = [wall, wall === latest[0] ? latest[1] + 1 : 0, machine];
      return latest;
    },
    /** Note a stamp read from another machine, so the next write outranks it. */
    observe(stamp) {
      if (Array.isArray(stamp) && compareStamps(stamp, latest) > 0) latest = [stamp[0], stamp[1], machine];
    },
    last: () => latest,
  };
}

/**
 * A machine's journal with nothing in it.
 * @returns {Journal}
 */
export function emptyJournal(machine, label = "") {
  return { v: 1, machine, label, updatedAt: new Date(0).toISOString(), entries: {} };
}

/**
 * The journal with one more write. Never mutates its input.
 * @param {Journal} journal
 * @param {string} key
 * @param {unknown} value null to delete
 * @param {Stamp} stamp
 * @returns {Journal}
 */
export function record(journal, key, value, stamp) {
  return {
    ...journal,
    updatedAt: new Date(stamp[0]).toISOString(),
    entries: { ...journal.entries, [key]: { h: stamp, value: value ?? null } },
  };
}

/**
 * Per key, the winning write across every journal, with the machine it came from.
 * @param {readonly Journal[]} journals
 * @returns {Map<string, {h: Stamp, value: unknown, machine: string}>}
 */
export function merge(journals) {
  const winners = new Map();
  const offer = (key, entry, machine) => {
    if (!Array.isArray(entry?.h)) return;
    const held = winners.get(key);
    if (!held || compareStamps(entry.h, held.h) > 0)
      winners.set(key, { h: entry.h, value: entry.value ?? null, machine });
  };
  for (const journal of journals) {
    const entries = Object.entries(journal?.entries ?? {});
    for (const [key, entry] of entries) offer(key, entry, journal.machine);
  }
  return winners;
}

/**
 * The journal without deletions older than TOMBSTONE_DAYS.
 * @param {Journal} journal
 * @param {number} [now]
 */
export function compact(journal, now = Date.now()) {
  const cutoff = now - TOMBSTONE_DAYS * DAY_MS;
  const entries = Object.fromEntries(
    Object.entries(journal.entries).filter(([, entry]) => entry.value !== null || entry.h[0] >= cutoff),
  );
  return { ...journal, entries };
}

/** The Drive file name of a machine's journal. */
export const journalName = (machine) => `journal-${machine}.json`;

/**
 * A journal as the bytes stored in Drive: the machine id in the clear (to name
 * the file's owner without the key), everything else sealed under the vault key
 * with the file's name as additional data.
 * @param {Journal} journal
 * @param {Buffer} vaultKey
 */
export function sealJournal(journal, vaultKey) {
  const name = journalName(journal.machine);
  return JSON.stringify({ v: 1, machine: journal.machine, sealed: seal(vaultKey, JSON.stringify(journal), name) });
}

/**
 * A journal from its stored bytes. Throws BadCiphertext when it does not open,
 * and refuses one whose sealed machine id differs from its file's.
 * @param {string} text
 * @param {Buffer} vaultKey
 * @returns {Journal}
 */
export function openJournal(text, vaultKey) {
  const outer = JSON.parse(text);
  const journal = JSON.parse(open(vaultKey, outer.sealed, journalName(outer.machine)).toString("utf8"));
  if (journal?.v !== 1 || journal.machine !== outer.machine || typeof journal.entries !== "object") {
    throw new Error(
      `The journal of ${String(outer.machine)} is not in the format this zclaude reads. Run \`zclaude sync off --erase\`, then \`zclaude sync on\`.`,
    );
  }
  return journal;
}
