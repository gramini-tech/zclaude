// Locking an account takes it out of contention: while someone uses it
// elsewhere (the web, Claude Desktop), or because cdeck set it aside itself (a
// login that expired, errors, a quarantined login). The daemon owns the lock and
// says who set it (`source`: manual, auth, penalty or quarantine); this module
// words it for the hover and the menu, and holds the durations a lock is offered
// for. Pure: no VS Code.

"use strict";

const { rightNow } = require("./time.js");
const { clock, countdown } = require("./usage.js");

const HOUR = 3_600_000;
/** Tomorrow's lock ends at this local hour, as the console's does. */
const TOMORROW_HOUR = 6;

/** "until 14:20 (in 1h 5m)", or "" for a lock with no end. */
function untilText(until, now) {
  if (typeof until !== "number") return "";
  const left = countdown(until, now);
  return `until ${clock(until, now)}${left ? ` (in ${left})` : ""}`;
}

/**
 * What a lock says, by who set it. A person's lock names its note and its end;
 * the three cdeck sets itself say why in plain words.
 * @param {{source?: string, until?: number | null, why?: string | null} | null | undefined} locked
 */
function lockText(locked, now = rightNow()) {
  if (!locked) return "";
  const until = untilText(locked.until, now);
  switch (locked.source) {
    case "auth":
      return `Locked: ${locked.why ?? "login expired"}. It comes back when it is signed in again${until ? `, or ${until}` : ""}.`;
    case "penalty":
      return `Sitting out after errors${until ? ` ${until}` : ""}${locked.why ? `: ${locked.why}` : ""}.`;
    case "quarantine":
      return `Quarantined: ${locked.why ?? "the renewal found this login unusable"}. It comes back when it is signed in again.`;
    default:
      return `Locked by you${locked.why ? ` (${locked.why})` : ""}, ${until || "until you unlock it"}.`;
  }
}

/** Whether the person set it, so the person can lift it; the others lift themselves. */
function isManual(locked) {
  return Boolean(locked) && (locked.source ?? "manual") === "manual";
}

/** Milliseconds from `now` to tomorrow morning, local time. */
function untilTomorrow(now = rightNow()) {
  const next = new Date(now);
  next.setDate(next.getDate() + 1);
  next.setHours(TOMORROW_HOUR, 0, 0, 0);
  return next.getTime() - now;
}

/** The durations offered when locking, as quick pick rows: a label and the `forMs` it sends (null: until unlocked). */
function durations(now = rightNow()) {
  return [
    { label: "Until I unlock it", forMs: null },
    { label: "1 hour", forMs: HOUR },
    { label: "4 hours", forMs: 4 * HOUR },
    { label: `Until tomorrow (${clock(now + untilTomorrow(now), now)})`, forMs: untilTomorrow(now) },
  ];
}

/** The request's body: the duration when there is one, the note when it is not blank. */
function lockBody(forMs, why) {
  const note = String(why ?? "").trim();
  return { ...(typeof forMs === "number" && { forMs }), ...(note && { why: note }) };
}

/** What the unlock asks, naming the account. */
function unlockQuestion(name) {
  return `Unlock "${name}"? It goes back into contention, and new work can be placed on it.`;
}

/** One line after a lock was set, from the daemon's answer. */
function lockedLine(name, answer, now = rightNow()) {
  return answer?.until
    ? `${name} is locked until ${clock(answer.until, now)}.`
    : `${name} is locked until you unlock it.`;
}

module.exports = { durations, isManual, lockBody, lockText, lockedLine, unlockQuestion, untilTomorrow };
