// A usage reading in words, for the hover and the menu: the clock (how long, and when, in this
// machine's zone), each window's number, the credits.
//
// The clock and the wording mirror the daemon's own (rust/src/ops/when.rs and
// rust/src/model/time.rs) rather than importing them: the extension is a separate
// CommonJS bundle with no build step, so it cannot reach into the daemon.

"use strict";

const { STATES } = require("./accounts.js");
const { rightNow } = require("./time.js");

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * How long until a window resets: "2h 8m", "45m", "6d 4h".
 * @param {number | null} at epoch milliseconds, as cdeck's JSON carries it
 */
function countdown(at, now = rightNow()) {
  if (typeof at !== "number" || !Number.isFinite(at)) return "";
  const left = at - now;
  if (left < 0) return "";
  if (left < MINUTE) return "now";
  if (left < HOUR) {
    const minutes = Math.round(left / MINUTE);
    // 59m30s rounds to 60 minutes, which is an hour and should say so.
    return minutes === 60 ? "1h" : `${minutes}m`;
  }
  if (left < DAY) {
    const hours = Math.floor(left / HOUR);
    const minutes = Math.round((left % HOUR) / MINUTE);
    return minutes === 0 || minutes === 60 ? `${hours + (minutes === 60 ? 1 : 0)}h` : `${hours}h ${minutes}m`;
  }
  const days = Math.floor(left / DAY);
  const hours = Math.round((left % DAY) / HOUR);
  return hours === 0 || hours === 24 ? `${days + (hours === 24 ? 1 : 0)}d` : `${days}d ${hours}h`;
}

/** The reset as a local wall-clock time, in this machine's zone and locale. */
function localTime(at, now = rightNow()) {
  if (typeof at !== "number" || !Number.isFinite(at)) return "";
  const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(at);
  const day = new Intl.DateTimeFormat("en-CA", { dateStyle: "short" });
  if (day.format(at) === day.format(now)) return time;
  const date = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short" }).format(at);
  return `${date}, ${time}`;
}

/**
 * A moment as a clock time, the way `cdeck router status` prints a spend-by time:
 * "14:20" within a day, "Sat 14:20" beyond it. In this machine's zone and locale.
 * @param {number | null} at epoch milliseconds
 */
function clock(at, now = rightNow()) {
  if (typeof at !== "number" || !Number.isFinite(at)) return "";
  const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(at);
  if (at - now < DAY) return time;
  const weekday = new Intl.DateTimeFormat(undefined, { weekday: "short" }).format(at);
  return `${weekday} ${time}`;
}

/** What is left to spend beyond the plan, when the account has that switched on. */
function creditsText(credits) {
  if (!credits) return "";
  if (credits.enabled) {
    if (credits.remaining === null || credits.remaining === undefined) return "credits on";
    const amount = credits.remaining.toFixed(2);
    return `credits ${credits.currency === "USD" ? `$${amount}` : `${amount} ${credits.currency ?? ""}`.trim()} left`;
  }
  if (credits.spendLimitReached) return "credit limit reached";
  return credits.reason === "out_of_credits" ? "credits spent" : "";
}

/** One window in the menu's one line: "5h 12% (1h 2m)", the reset while one is running. */
function windowText(label, window, now) {
  if (!window) return null;
  const left = countdown(window.resetsAt, now);
  return `${label} ${Math.round(window.pct)}%${left ? ` (${left})` : ""}`;
}

/** "5h 12% (1h 2m) · wk 61% (3d)", a model's own week once it has been used, or why there are no numbers. */
function usageText(usage, now = rightNow()) {
  if (!usage) return "";
  if (Object.hasOwn(STATES, usage.state)) return STATES[usage.state];
  return [
    windowText("5h", usage.fiveHour, now),
    windowText("wk", usage.weekly, now),
    ...usedModels(usage).map((scope) => windowText(scope.name, { pct: scope.pct }, now)),
  ]
    .filter(Boolean)
    .join(" · ");
}

/** The per-model weeks of a reading that have been spent from: an untouched one says nothing the week does not. */
function usedModels(usage) {
  return (usage?.scoped ?? []).filter((scope) => Math.round(scope.pct) > 0);
}

/** The models any account has a week of its own for, in the order they first appear: one column each. */
function modelWindows(entries) {
  const models = new Map();
  const scopes = entries.flatMap((entry) => entry.usage?.scoped ?? []);
  for (const { name, tier } of scopes) if (!models.has(name)) models.set(name, { name, tier });
  return [...models.values()];
}

/** How long ago, short: "now", "4 min ago", "3 h ago"; "" for no time. */
function ago(iso, now = rightNow()) {
  const at = Date.parse(iso ?? "");
  if (!Number.isFinite(at)) return "";
  const minutes = Math.max(0, Math.round((now - at) / MINUTE));
  if (minutes === 0) return "now";
  return minutes < 90 ? `${minutes} min ago` : `${Math.round(minutes / 60)} h ago`;
}

module.exports = { ago, clock, countdown, creditsText, localTime, modelWindows, usageText };
