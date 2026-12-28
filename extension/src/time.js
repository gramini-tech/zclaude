"use strict";

// The daemon knows the right time; the clock of the machine that VS Code runs on may be wrong.

/** Below this it is the way there and back, and no wrong clock. */
const OFF_MS = 2000;
let ahead = 0;

/** The daemon says the right time (ms since the epoch) with every answer. */
function hearTime(ms) {
  const off = Number(ms) - Date.now();
  if (Number(ms) > 0) ahead = Math.abs(off) < OFF_MS ? 0 : off;
}

/** The right time, ms since the epoch: what a moment that the daemon names is compared with. */
function rightNow() {
  return Date.now() + ahead;
}

module.exports = { hearTime, rightNow };
