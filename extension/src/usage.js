// A usage reading as the hover and the menu show it: the clock (how long, and when, in
// this machine's zone), the words for each state, and the bar.
//
// The clock and the wording mirror the daemon's own (rust/src/ops/when.rs and
// rust/src/model/time.rs) rather than importing them: the extension is a separate
// CommonJS bundle with no build step, so it cannot reach into the daemon.

"use strict";

const { STATES } = require("./accounts.js");
const { twoLines } = require("./html.js");

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * How long until a window resets: "2h 8m", "45m", "6d 4h".
 * @param {number | null} at epoch milliseconds, as zclaude's JSON carries it
 */
function countdown(at, now = Date.now()) {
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
function localTime(at, now = Date.now()) {
  if (typeof at !== "number" || !Number.isFinite(at)) return "";
  const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(at);
  const day = new Intl.DateTimeFormat("en-CA", { dateStyle: "short" });
  if (day.format(at) === day.format(now)) return time;
  const date = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short" }).format(at);
  return `${date}, ${time}`;
}

/**
 * A moment as a clock time, the way `zclaude router status` prints a spend-by time:
 * "14:20" within a day, "Sat 14:20" beyond it. In this machine's zone and locale.
 * @param {number | null} at epoch milliseconds
 */
function clock(at, now = Date.now()) {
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

/**
 * A window in the list: the number, and nothing else.
 *
 * The list gives each row one short line in a proportional font. Anything more
 * there either says nothing, like a gauge that cannot render, or runs off the
 * end and is clipped, like a clock after every window. Both belong in the
 * hover, which is wide, fixed-width and can hold them.
 */
function windowText(label, window) {
  return window ? `${label} ${Math.round(window.pct)}%` : null;
}

/** "5h 12% · wk 61% · Fable 91%", or why there are no numbers. */
function usageText(usage) {
  if (!usage) return "";
  if (Object.hasOwn(STATES, usage.state)) return STATES[usage.state];
  const parts = [
    windowText("5h", usage.fiveHour),
    windowText("wk", usage.weekly),
    ...(usage.scoped ?? []).map((scope) => windowText(scope.name, scope)),
  ].filter(Boolean);
  if (parts.length === 0) return "";
  return usage.state === "stale" ? `${parts.join(" · ")} (cached)` : parts.join(" · ");
}

/** Where a window stops being comfortable, and where it stops being fine. */
const WARN = 60;
const CRITICAL = 85;

/**
 * The colours a bar is drawn in.
 *
 * Fixed hexes rather than theme variables: the sanitiser that runs over a
 * hover's HTML only lets `background-color` through when it is a literal, so
 * `var(--vscode-charts-green)` is dropped and the bar disappears. These are the
 * chart colours from the default dark and light themes, which read on both.
 */
const COLOURS = { calm: "#3fb950", warn: "#d29922", critical: "#f85149", track: "#6e768166" };

function severity(pct) {
  if (pct >= CRITICAL) return "critical";
  if (pct >= WARN) return "warn";
  return "calm";
}

/** A column's heading: short, since the hover gives a column little width. */
function columnTitle(name) {
  if (name === "5 hours") return "5h";
  if (name === "week") return "Week";
  return name;
}

/** Every window a column is needed for, in the order they first appear. */
function windowNames(profiles, usage) {
  const models = [];
  for (const profile of profiles) {
    const scopes = usage[profile.name]?.scoped ?? [];
    for (const scope of scopes) {
      if (!models.includes(scope.name)) models.push(scope.name);
    }
  }
  return ["5 hours", "week", ...models];
}

function windowOf(own, name) {
  if (name === "5 hours") return own?.fiveHour ?? null;
  if (name === "week") return own?.weekly ?? null;
  return (own?.scoped ?? []).find((scope) => scope.name === name) ?? null;
}

const CELLS = 5;

/**
 * A bar, drawn as two coloured spans.
 *
 * VS Code's hover renders a safe subset of HTML: `span` may carry a
 * `background-color`, and the only way to give it width is to fill it with
 * something. Figure spaces are that something: fixed width, and invisible
 * against the colour behind them.
 */
function bar(pct) {
  const clamped = Math.min(100, Math.max(0, pct));
  // Anything spent at all shows a cell: an empty bar beside "5%" reads as a
  // rounding bug rather than as a nearly-untouched window.
  const filled = clamped === 0 ? 0 : Math.max(1, Math.round((clamped / 100) * CELLS));
  const block = (count, colour) => {
    if (count === 0) return "";
    const fill = "\u{2007}".repeat(count);
    return `<span style="background-color:${colour};">${fill}</span>`;
  };
  return `${block(filled, COLOURS[severity(pct)])}${block(CELLS - filled, COLOURS.track)}`;
}

/** One window: the bar and the number, with when it comes back beneath. */
function windowCell(window, now) {
  if (!window) return twoLines("–", "");
  const pct = Math.round(window.pct);
  // Hard spaces throughout: a break inside "1h 12m" would put the "12m" on a
  // line of its own, which is the wrap this is here to prevent.
  const left = countdown(window.resetsAt, now).replaceAll(" ", "&nbsp;");
  return twoLines(`${bar(pct)}&nbsp;${pct}%`, left);
}

/** How long ago, short: "12 s ago", "4 min ago", "3 h ago". */
function ago(iso, now = Date.now()) {
  const at = Date.parse(iso ?? "");
  if (!Number.isFinite(at)) return "";
  const seconds = Math.max(0, Math.round((now - at) / 1000));
  if (seconds < 90) return `${seconds} s ago`;
  if (seconds < 90 * 60) return `${Math.round(seconds / 60)} min ago`;
  return `${Math.round(seconds / 3600)} h ago`;
}

module.exports = {
  ago,
  bar,
  clock,
  columnTitle,
  countdown,
  creditsText,
  localTime,
  usageText,
  windowCell,
  windowNames,
  windowOf,
};
