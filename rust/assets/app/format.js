// How the page says times and levels. The countdowns take `now` (ms), so a
// test can ask about a fixed moment.

const MINUTE = 60_000;
/** Below this it is the way there and back, and no wrong clock. */
const OFF_MS = 2000;
let ahead = 0;

/** The daemon says the right time (ms since the epoch) with every answer: this device's clock may be wrong. */
export function hearTime(ms) {
  const off = Number(ms) - Date.now();
  if (Number(ms) > 0) ahead = Math.abs(off) < OFF_MS ? 0 : off;
}

/** The right time, ms since the epoch: what a moment that the daemon names is compared with. */
export function rightNow() {
  return Date.now() + ahead;
}

/** A moment as a local clock time, HH:MM. */
export function clock(ms) {
  if (!ms) return "";
  const at = new Date(ms);
  const two = (part) => String(part).padStart(2, "0");
  return `${two(at.getHours())}:${two(at.getMinutes())}`;
}

/** A moment as a local clock time with seconds, HH:MM:SS. */
export function stamp(ms) {
  if (!ms) return "";
  const at = new Date(ms);
  const two = (part) => String(part).padStart(2, "0");
  return `${two(at.getHours())}:${two(at.getMinutes())}:${two(at.getSeconds())}`;
}

/**
 * A token count as a person types it: `1M`, `200K`, `1.5m`, `128000`, `1,000,000`.
 * The number of tokens, or null when it is not one (decimal units, as Z.ai's
 * guide counts them: 1M is 1,000,000).
 */
export function parseTokens(text) {
  const clean = String(text ?? "")
    .trim()
    .toUpperCase()
    .replaceAll(/[\s,]/gu, "");
  const unit = clean.endsWith("M") ? 1_000_000 : clean.endsWith("K") ? 1000 : 1;
  const number = Number(unit === 1 ? clean : clean.slice(0, -1));
  if (!Number.isFinite(number) || number <= 0) return null;
  const tokens = number * unit;
  return Number.isSafeInteger(tokens) ? tokens : null;
}

/** A token count as a short label: `1M`, `500K`, `128K`, or the number below a thousand. */
export function tokensText(tokens) {
  if (typeof tokens !== "number" || !Number.isFinite(tokens) || tokens <= 0) return "unknown";
  const short = (value, unit) => {
    const rounded = Math.round(value * 10) / 10;
    return `${Number.isSafeInteger(rounded) ? rounded.toFixed(0) : rounded}${unit}`;
  };
  if (tokens >= 1_000_000) return short(tokens / 1_000_000, "M");
  if (tokens >= 1000) return short(tokens / 1000, "K");
  return String(tokens);
}

/** A count as a person reads it: 1,234. */
export function count(value) {
  return typeof value === "number" ? value.toLocaleString() : "";
}

/** "in 12m", "in 3h 5m", "in 2d", or "now" when it has passed. */
export function inText(ms, now = rightNow()) {
  if (!ms) return "";
  const left = ms - now;
  if (left <= 0) return "now";
  const minutes = Math.round(left / MINUTE);
  if (minutes < 60) return `in ${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `in ${hours}h ${minutes % 60}m`;
  return `in ${Math.round(hours / 24)}d`;
}

/** A stretch of time, as the terminal says it: "250 ms", "72 s", "1 m 12 s", "2 h 3 m". */
export function lengthText(ms) {
  const seconds = Math.round(Number(ms) / 1000);
  if (Number.isNaN(seconds) || seconds <= 0) return `${Math.round(Number(ms) || 0)} ms`;
  if (seconds < 60) return `${seconds} s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)} m${seconds % 60 ? ` ${seconds % 60} s` : ""}`;
  const hours = Math.floor(seconds / 3600);
  if (hours < 48) return `${hours} h ${Math.floor((seconds % 3600) / 60)} m`;
  return `${Math.floor(hours / 24)} d ${hours % 24} h`;
}

/** How long ago a moment was, in one unit: "now", "40 s ago", "12 m ago", "3 h ago", "2 d ago"; "" without a moment. */
export function agoText(ms, now = rightNow()) {
  if (!ms) return "";
  const gone = Math.max(0, now - ms);
  if (gone < 5000) return "now";
  const unit = (size, word) => `${Math.round(gone / size)} ${word} ago`;
  if (gone < MINUTE) return unit(1000, "s");
  if (gone < 60 * MINUTE) return unit(MINUTE, "m");
  if (gone < 48 * 60 * MINUTE) return unit(60 * MINUTE, "h");
  return unit(24 * 60 * MINUTE, "d");
}

/** "resets in 12m" for a usage window; "resetting" once its reset time passed. */
export function resetsText(ms, now = rightNow()) {
  if (!ms) return "";
  const left = inText(ms, now);
  return left === "now" ? "resetting" : `resets ${left}`;
}

/** A date and time for things that happened (started at, created at). */
export function dateTime(value) {
  if (!value) return "";
  const ms = typeof value === "number" ? value : Date.parse(value);
  if (!Number.isFinite(ms) || ms <= 0) return "";
  // The month by its name: 1/2 is another day for every second reader.
  return new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

/** A usage bar's tone. */
export function level(pct, critical) {
  const value = Number(pct) || 0;
  if (critical || value >= 90) return "hot";
  if (value >= 70) return "warn";
  return "ok";
}

/** The first word of a sentence, so a long server message still fits a status line. */
export function firstLine(text) {
  return String(text ?? "").split("\n", 1)[0];
}
