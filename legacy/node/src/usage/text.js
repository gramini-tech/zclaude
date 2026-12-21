// How a reading is said: the one vocabulary of states, and the lines a list, a
// picker and a hover print for them. Pure functions of a reading; nothing here
// reads a file or asks the network.

import { countdown, resetPhrase } from "./when.js";

/**
 * Every state a reading can have, and what a row says for the ones that carry
 * no numbers. The one vocabulary: the picker's table, `profile list --usage`,
 * the hover and the router's ranking all read it from here. `ok` and `stale`
 * carry numbers and say nothing here.
 */
export const STATE_TEXT = Object.freeze({
  unauthorized: "sign in to see usage",
  dead: "login expired",
  // The access token is spent and something else (Claude Code, a live session)
  // is the one that renews it; zclaude does not race it.
  "stale-token": "access token expired; Claude Code renews it",
  throttled: "usage rate limited, try again shortly",
  offline: "usage unavailable",
  error: "usage unavailable",
  unknown: "",
});

/**
 * The states a sign-in fixes, and nothing else does. One set for every
 * surface: these settle the question (last week's numbers are not a better
 * answer than saying so), the router passes over such an account, and the
 * hover offers the sign-in.
 */
export const SIGNED_OUT = Object.freeze(new Set(["unauthorized", "dead"]));

/**
 * A window a reset time is worth showing for. At 4% nobody is waiting for the
 * clock, and a row that repeats "resets in 6d" three times buries the numbers
 * that were the point of it.
 */
const PRESSED = 50;

/**
 * One window, with its percentage in a fixed three columns.
 *
 * The terminal is monospace, so padding is the whole difference between rows
 * that line up and rows that merely follow each other: "5h   3%" over
 * "5h 100%" puts every later column in the same place on every row.
 */
function windowText(label, window) {
  return window ? `${label} ${String(Math.round(window.pct)).padStart(3)}%` : null;
}

/**
 * The clock for whichever window is closest to its ceiling, at the end of the
 * line rather than beside its own percentage.
 *
 * One clock, and always last: a clock in the middle of the row pushed every
 * later column somewhere different on every row, which is exactly what the
 * padding above is there to prevent.
 */
function resetTail(windows, now) {
  const worst = windows.filter(Boolean).toSorted((a, b) => b.pct - a.pct)[0];
  if (!worst || Math.round(worst.pct) < PRESSED) return "";
  const left = countdown(worst.resetsAt, now);
  return left ? `⟳${left}` : "";
}

/** What is left to spend beyond the plan, when that is switched on. */
export function formatCredits(credits) {
  if (!credits) return "";
  if (credits.enabled) {
    if (credits.remaining === null) return "credits on";
    const amount = credits.remaining.toFixed(2);
    return `credits ${credits.currency === "USD" ? `$${amount}` : `${amount} ${credits.currency ?? ""}`.trim()} left`;
  }
  if (credits.spendLimitReached) return "credit limit reached";
  // A deliberate "off" is not news; running out is.
  return credits.reason === "out_of_credits" ? "credits spent" : "";
}

/**
 * What to do about a login, when that is what is wrong.
 *
 * One place, because four surfaces show this state (the picker, `profile list
 * --usage`, `doctor` and the editor's hover), and a row that says "login
 * expired" without saying what to do about it is a dead end in all four.
 *
 * Two answers. A registered profile is signed in by name. The `claude` row is
 * the default login, which Claude Code owns and asks for itself: there is
 * nothing for zclaude to run, and zclaude never signs that login in or out.
 *
 * @param {object | null} usage
 * @param {string | {id?: string, name?: string, builtin?: boolean}} profile
 * @returns {{command: string | null, why: string, how: string, here: boolean} | null}
 */
export function signInHint(usage, profile) {
  const state = usage?.state;
  if (!state || !SIGNED_OUT.has(state)) return null;
  const why = STATE_TEXT[state];
  const name = typeof profile === "string" ? profile : (profile?.id ?? profile?.name ?? "");
  const builtin = typeof profile === "object" && profile?.builtin === true;
  if (!builtin) {
    const command = `zclaude account login ${name}`;
    return { command, why, how: `run \`${command}\``, here: true };
  }
  return { command: null, why, how: "launch it; Claude Code asks for a login itself", here: false };
}

/**
 * Percentages, as a line a list can show, with the reset clock on whichever
 * window is close enough to matter.
 * @param {object | null} usage
 * @param {number} [now]
 */
export function formatUsage(usage, now = Date.now()) {
  if (!usage) return "";
  if (Object.hasOwn(STATE_TEXT, usage.state)) {
    // A server error is worth its status: "HTTP 500" and "HTTP 404" lead elsewhere.
    return usage.state === "error" && usage.detail ? `${STATE_TEXT.error} (${usage.detail})` : STATE_TEXT[usage.state];
  }
  const scoped = usage.scoped ?? [];
  const parts = [
    windowText("5h", usage.fiveHour),
    windowText("wk", usage.weekly),
    ...scoped.map((scope) => windowText(scope.name, scope)),
  ].filter(Boolean);
  if (parts.length === 0) return "";
  // Credit only when there is a balance to know about. An account that never
  // turned it on repeating "credits spent" on every row says nothing and costs
  // the width that the numbers need; `profile list --usage` spells it out.
  const credit = usage.credits?.enabled || usage.credits?.spendLimitReached ? formatCredits(usage.credits) : "";
  const tail = [
    resetTail([usage.fiveHour, usage.weekly, ...scoped], now),
    credit,
    usage.state === "stale" ? "(cached)" : "",
  ].filter(Boolean);
  return [parts.join(" · "), ...tail].join("  ");
}

/**
 * Every window with its own reset, for a line with room: `profile show`, the
 * highlighted row's detail, the extension's hover.
 * @param {object | null} usage
 * @param {number} [now]
 * @param {{locale?: string, timeZone?: string}} [options]
 * @returns {Array<{label: string, pct: number, resets: string}>}
 */
export function usageRows(usage, now = Date.now(), options = {}) {
  if (!usage || Object.hasOwn(STATE_TEXT, usage.state)) return [];
  const windows = [
    usage.fiveHour ? { label: "5 hours", window: usage.fiveHour } : null,
    usage.weekly ? { label: "week", window: usage.weekly } : null,
    ...(usage.scoped ?? []).map((scope) => ({ label: `${scope.name} week`, window: scope })),
  ].filter(Boolean);
  return windows.map(({ label, window }) => ({
    label,
    pct: Math.round(window.pct),
    resets: resetPhrase(window.resetsAt, now, options),
  }));
}
