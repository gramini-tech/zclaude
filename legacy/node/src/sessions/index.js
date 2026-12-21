// Who is using which account right now.
//
// The question the launcher wants answered is "would starting this profile be
// the second thing on that account", and the answer has three parts:
//
//   1. Sessions zclaude started. Recorded at launch, removed at exit, verified
//      against the process that claims to be them.
//   2. Sessions it did not. A plain `claude`, or the editor's extension. Each
//      one's CLAUDE_CONFIG_DIR is read from its environment: a profile's
//      directory means that profile, none means the default login (`claude`).
//   3. How long each has been quiet, so an open-but-idle terminal is not
//      mistaken for one burning through the window.
//
// Honest limit: this is one machine. A session on your laptop is invisible to
// your desktop, and both spend the same account.

import { activityState, lastActivity } from "./activity.js";
import { listRegistered } from "../profiles/registry.js";
import { claudeProcesses, processConfigDir, runningRecords } from "./liveness.js";
import { forgetSession, readSessions } from "./store.js";

/**
 * @typedef {object} LiveSession
 * @property {string} id
 * @property {string} profile
 * @property {string} account
 * @property {string | null} accountKey the account it runs on, by identity; null for one recorded without it
 * @property {number} pid
 * @property {string} cwd
 * @property {number} startedAt
 * @property {number} lastActiveAt 0 when nothing could be read
 * @property {"working" | "idle" | "unknown"} state
 * @property {boolean} tracked false for one zclaude did not start
 * @property {string | null} host the machine that started it
 * @property {boolean} [routed] whether it reaches Anthropic through the local router
 */

/**
 * Every session still running, with the dead records cleared away.
 *
 * Reaping happens here rather than in a sweeper because this is the moment
 * somebody is asking: a record whose process is gone is removed as it is
 * noticed, so the directory cannot grow without bound however many terminals
 * were closed with the window button.
 *
 * @param {{env?: NodeJS.ProcessEnv, now?: number, reap?: boolean, activity?: boolean}} [options]
 * @returns {Promise<LiveSession[]>}
 */
export async function liveSessions({ env = process.env, now = Date.now(), reap = true, activity = true } = {}) {
  const records = await readSessions({ env });
  const answers = await runningRecords(records);
  const checked = records.map((record, index) => ({ record, alive: answers[index] }));
  const live = checked.filter((one) => one.alive).map((one) => one.record);
  if (reap) {
    await Promise.all(checked.filter((one) => !one.alive).map((one) => forgetSession(one.record.id, { env })));
  }
  const withActivity = await Promise.all(
    live.map(async (record) => {
      // A caller that only counts sessions (the router's ranking) skips the
      // transcript scan that tells working from idle.
      const lastActiveAt = activity ? await lastActivity(record) : 0;
      return {
        id: record.id,
        profile: record.profile,
        account: record.account ?? null,
        accountKey: typeof record.accountKey === "string" ? record.accountKey : null,
        pid: record.pid,
        cwd: record.cwd,
        startedAt: record.startedAt,
        host: record.host ?? null,
        // Rebuilt field by field rather than spread, so a key added to the
        // record is invisible here until it is named. `routed` was: without
        // this line `busyProfiles` filtered on a property that was never
        // carried across, so the filter silently did nothing.
        routed: record.routed === true,
        lastActiveAt,
        state: activityState(lastActiveAt, record.startedAt, now),
        tracked: true,
      };
    }),
  );
  return withActivity;
}

/**
 * Sessions zclaude did not start, attributed by the config directory each was
 * started with: a profile's directory is that profile, none is the default
 * login (`claude`), and an environment that cannot be read is unattributed.
 * @param {{ours: LiveSession[], profiles?: Array<{name: string, dir: string}>, psImpl?: (args: string[]) => Promise<string>, dirOf?: (pid: number, known: string[]) => Promise<string | null>}} args
 * @returns {Promise<LiveSession[]>}
 */
export async function untrackedSessions({ ours, profiles = [], psImpl, dirOf }) {
  const mine = new Set([process.pid, ...ours.map((session) => session.pid)]);
  const processes = await claudeProcesses(psImpl ? { psImpl } : {});
  const known = profiles.map((profile) => profile.dir);
  const lookup = dirOf ?? ((pid, dirs) => processConfigDir(pid, { known: dirs, ...(psImpl && { psImpl }) }));
  const found = processes.filter((entry) => !mine.has(entry.pid));
  return Promise.all(
    found.map(async (entry) => {
      const dir = await lookup(entry.pid, known).catch(() => null);
      const owner = dir === "" ? "claude" : (profiles.find((profile) => profile.dir === dir)?.name ?? null);
      return {
        id: `pid:${entry.pid}`,
        profile: owner,
        account: null,
        accountKey: null,
        pid: entry.pid,
        cwd: null,
        // Nothing zclaude started, so nothing zclaude routed.
        routed: false,
        // Nothing outside the process says when it last did anything.
        startedAt: 0,
        host: null,
        lastActiveAt: 0,
        state: /** @type {const} */ ("unknown"),
        tracked: false,
      };
    }),
  );
}

/**
 * Everything running on this machine: what zclaude started, and what it did
 * not, each attributed to a profile where that can be established.
 * @param {{env?: NodeJS.ProcessEnv, now?: number, reap?: boolean, psImpl?: (args: string[]) => Promise<string>, dirOf?: (pid: number, known: string[]) => Promise<string | null>}} [options]
 * @returns {Promise<LiveSession[]>}
 */
export async function allSessions({ env = process.env, now = Date.now(), reap = true, psImpl, dirOf } = {}) {
  const ours = await liveSessions({ env, now, reap });
  // Only profiles with a config directory run sessions.
  const profiles = await listRegistered(env)
    .then((records) => records.filter((record) => record.dir))
    .catch(() => []);
  const others = await untrackedSessions({ ours, profiles, psImpl, dirOf }).catch(() => []);
  return [...ours, ...others];
}

/** @returns {Map<string, {working: number, idle: number, unknown: number, total: number, newest: number}>} */
function countBy(sessions, keyOf) {
  const counts = new Map();
  for (const session of sessions) {
    const key = keyOf(session);
    if (!key) continue;
    const entry = counts.get(key) ?? { working: 0, idle: 0, unknown: 0, total: 0, newest: 0 };
    entry[session.state] += 1;
    entry.total += 1;
    entry.newest = Math.max(entry.newest, session.lastActiveAt || session.startedAt);
    counts.set(key, entry);
  }
  return counts;
}

/**
 * Sessions grouped by the profile they were started on, for whatever is about
 * that profile's directory and credential (lineage.js).
 * @param {LiveSession[]} sessions
 */
export function byProfile(sessions) {
  return countBy(sessions, (session) => session.profile);
}

/**
 * Sessions grouped by the account they were started on (identity.js
 * accountKey). This is what "busy" means for a quota: the default login
 * signed in to another account since a session began does not make the new
 * account busy, and a profile on the same account as the default login
 * shares its load.
 * @param {LiveSession[]} sessions
 */
export function byAccount(sessions) {
  return countBy(sessions, (session) => session.accountKey);
}

/**
 * The one-word marker a menu row can carry: whether this account is busy, and
 * how busy. Nothing at all when it is free, because a marker on every row
 * carries no information.
 * @param {{working: number, idle: number, unknown: number, total: number} | undefined} counts
 */
export function busyMarker(counts) {
  if (!counts || counts.total === 0) return "";
  if (counts.working > 0) return counts.total > 1 ? `● ${counts.total} running` : "● running";
  if (counts.unknown > 0) return counts.total > 1 ? `○ ${counts.total} open` : "○ open";
  return counts.total > 1 ? `○ ${counts.total} idle` : "○ idle";
}
