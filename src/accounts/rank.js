// Which account has the most room for a class of work.
//
// Pure functions of an inventory snapshot: nothing here reads a file, takes a
// lock or makes a request. Two callers use it. Auto picks the account a new
// session starts on; the router picks the account each request goes to. Neither
// moves a login anywhere, so there is no dwell, cooldown or switch budget here:
// serving two accounts in the same second costs nothing.
//
// Two rules shape the ranking:
//
//   - the tightest window binds. Hitting the 5-hour or the weekly limit blocks
//     every prompt whatever the model, and Fable has a weekly ceiling of its
//     own, so the constraint is always the worst of those that apply
//   - room is measured in work, not percent. 3% used of a Max 20x seat is nine
//     times the room of 55% used of a 5x seat, so a percentage is multiplied by
//     the plan's size before anything is compared

import { CLASS_WEIGHT } from "./model-class.js";
import { SIGNED_OUT } from "../usage/text.js";

/** An account is left alone once its tightest window reaches this. */
const CEILING = 95;

/**
 * @typedef {object} Account
 * @property {string} name
 * @property {string} provider
 * @property {string | null} [accountUuid]
 * @property {string | null} [organizationUuid]
 * @property {number} weight how many Pro plans this seat is worth
 * @property {string} state the usage lookup's verdict
 * @property {boolean} [refreshExpired]
 * @property {boolean} [quarantined]
 * @property {boolean} [drifted] holding another account's login than the one it is for
 * @property {{fiveHour?: object | null, weekly?: object | null, scoped?: object[]} | null} [windows]
 * @property {number} [sessions]
 */

/**
 * The windows that constrain a class: the 5-hour, the week, and any scoped
 * window named after the class.
 * @param {Account} account
 * @param {string} klass
 */
export function bindingWindows(account, klass) {
  const windows = account.windows ?? {};
  const found = [
    { key: "fiveHour", window: windows.fiveHour ?? null },
    { key: "weekly", window: windows.weekly ?? null },
  ];
  const scoped = windows.scoped ?? [];
  for (const scope of scoped) {
    if (String(scope.name).toLowerCase() === klass) found.push({ key: scope.name, window: scope });
  }
  return found.filter((entry) => entry.window);
}

/**
 * How full the tightest binding window is. A `critical` severity is floored at
 * 99 whatever number came with it: the provider has already said it is spent.
 * @param {Account} account
 * @param {string} klass
 * @returns {{pct: number, window: string | null, unknown: boolean}}
 */
export function binding(account, klass) {
  const windows = bindingWindows(account, klass);
  if (windows.length === 0) return { pct: 0, window: null, unknown: true };
  let worst = { pct: -1, window: null, unknown: false };
  for (const { key, window } of windows) {
    const reported = Number(window.pct);
    const floor = window.severity === "critical" ? 99 : 0;
    const pct = Math.max(floor, Number.isFinite(reported) ? reported : 0);
    if (pct > worst.pct) worst = { pct, window: key, unknown: !Number.isFinite(reported) };
  }
  return worst;
}

/**
 * Whether this account can serve Anthropic work at all, before any question of
 * how full it is. A failed lookup is never an empty account: the usage cache
 * keeps serving its last good numbers, and reading a dead login as 0% is how an
 * expired account gets picked first.
 * @param {Account} account
 * @returns {{ok: boolean, reason: string | null}}
 */
function usable(account) {
  const no = (reason) => ({ ok: false, reason });
  if (account.provider !== "anthropic") return no("it is a Z.ai key, not an Anthropic account");
  if (account.refreshExpired) return no("its refresh token has expired; sign it in again");
  if (account.quarantined) return no("its login was rejected; sign it in again");
  if (account.drifted) return no("it holds another account's login than the one it is for; sign it in again");
  if (SIGNED_OUT.has(account.state)) return no(account.state === "dead" ? "its login expired" : "it is signed out");
  return { ok: true, reason: null };
}

/**
 * Whether this account could take work of this class right now.
 * @param {Account} account
 * @param {string} klass
 * @returns {{ok: boolean, reason: string | null}}
 */
export function eligibility(account, klass) {
  const serving = usable(account);
  if (!serving.ok) return serving;
  const full = binding(account, klass);
  if (full.pct >= CEILING) {
    return { ok: false, reason: `its ${full.window ?? "usage"} window is at ${Math.round(full.pct)}%` };
  }
  return { ok: true, reason: null };
}

/**
 * What is left on this account, in units of the class being asked for: the
 * headroom under the ceiling times the plan's size, divided by what the class
 * costs.
 * @param {Account} account
 * @param {string} klass
 */
export function capacity(account, klass) {
  const remaining = Math.max(0, CEILING - binding(account, klass).pct);
  return (account.weight * remaining) / 100 / (CLASS_WEIGHT[klass] ?? 1);
}

/** A 5-hour window not yet opened: the best place to start, since opening one costs nothing now. */
function windowClosed(account) {
  const five = account.windows?.fiveHour;
  if (!five) return true;
  return (Number(five.pct) || 0) === 0 && !five.resetsAt;
}

/** A stable tie-break, so identical inputs always give an identical answer. */
function tiebreak(account) {
  const text = account.accountUuid ?? account.name ?? "";
  let hash = 2_166_136_261;
  for (let index = 0; index < text.length; index += 1) {
    hash = Math.imul(hash ^ text.codePointAt(index), 16_777_619) >>> 0;
  }
  return hash;
}

/**
 * Eligible accounts, most room first. Ties go to an unopened 5-hour window,
 * then the emptier week, then fewer running sessions.
 * @param {Account[]} accounts
 * @param {string} klass
 * @returns {Array<{account: Account, capacity: number}>}
 */
export function rank(accounts, klass) {
  return accounts
    .filter((account) => eligibility(account, klass).ok)
    .map((account) => ({ account, capacity: capacity(account, klass) }))
    .toSorted((a, b) => {
      if (b.capacity !== a.capacity) return b.capacity - a.capacity;
      const closed = Number(windowClosed(b.account)) - Number(windowClosed(a.account));
      if (closed !== 0) return closed;
      const weekly = (Number(a.account.windows?.weekly?.pct) || 0) - (Number(b.account.windows?.weekly?.pct) || 0);
      if (weekly !== 0) return weekly;
      const sessions = (a.account.sessions ?? 0) - (b.account.sessions ?? 0);
      if (sessions !== 0) return sessions;
      return tiebreak(a.account) - tiebreak(b.account);
    });
}

/**
 * When every usable account is spent, the one whose binding window comes back
 * first. A window with no reset time is not something to wait for.
 * @param {Account[]} accounts
 * @param {string} klass
 * @param {{now?: number}} [options]
 * @returns {{account: Account, at: number} | null}
 */
function soonestBack(accounts, klass, { now = Date.now() } = {}) {
  const waiting = accounts
    .filter((account) => usable(account).ok)
    .map((account) => {
      const times = bindingWindows(account, klass)
        .map((entry) => Date.parse(entry.window.resetsAt))
        .filter((at) => Number.isFinite(at) && at > now);
      return { account, at: times.length > 0 ? Math.min(...times) : null };
    })
    .filter((entry) => entry.at !== null)
    .toSorted((a, b) => a.at - b.at || tiebreak(a.account) - tiebreak(b.account));
  return waiting[0] ?? null;
}

/**
 * Where new work of this class should start. Never refuses: when nothing has
 * room it names the account that comes back first, because the refusal belongs
 * to the provider rather than to a launcher.
 * @param {Account[]} accounts
 * @param {string} klass
 * @param {{now?: number}} [options]
 * @returns {{target: string | null, reason: string}}
 */
export function pick(accounts, klass, { now = Date.now() } = {}) {
  const [best] = rank(accounts, klass);
  if (best) {
    const full = binding(best.account, klass);
    const used = full.unknown ? "usage unknown" : `${Math.round(full.pct)}% of its tightest window used`;
    return { target: best.account.name, reason: `the most room left (${used})` };
  }
  const back = soonestBack(accounts, klass, { now });
  if (back) return { target: back.account.name, reason: "every account is spent; this one comes back first" };
  return { target: null, reason: "no account can take this work" };
}
