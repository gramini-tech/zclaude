// What a refresh says out loud: the router moving a session to another organization,
// and a machine asking to join sync.

"use strict";

const vscode = require("vscode");
const { DEFAULT_LOGIN, signInAlarms, signInNeed } = require("./accounts.js");
const { change } = require("./calls.js");
const { tell } = require("./host.js");

/** The last move across organizations this window has seen; the first read only sets it. */
let movesSeen = null;

/**
 * Say when the router moved a session to an account in another organization,
 * and whether that worked (\`zclaude router status\` keeps the tally). Each
 * move is said once; one made before this window opened is not replayed.
 */
function announceMoves(router) {
  const last = router?.moves?.last ?? null;
  const at = last?.at ?? 0;
  if (movesSeen === null || at <= movesSeen) {
    movesSeen = Math.max(movesSeen ?? 0, at);
    return;
  }
  movesSeen = at;
  const what = `${last.session} moved to ${last.account}, an account in another organization`;
  if (last.status >= 200 && last.status < 300) {
    const dropped = last.dropped ? `; ${last.dropped} thinking block${last.dropped === 1 ? "" : "s"} dropped` : "";
    tell(`zclaude: ${what}. It worked${dropped}.`);
  } else tell(`zclaude: ${what}. It failed: HTTP ${last.status}${last.error ? `, ${last.error}` : ""}.`, "error");
}

/** The sign-ins already asked for in this window, by account and what is wrong; one that was made is forgotten. */
const askedSignIns = new Set();

/**
 * Say that an account needs signing in again, once for each time it does: which account, what is
 * wrong and who to sign in as, with the button that does it. Without this the first sign of a dead
 * login was Claude Code's own sign-in page, which names no account (owner, 23 Dec: signed in to the
 * wrong one). Only the window in front speaks.
 */
async function askSignIns({ entries, chosen }, signIn) {
  const alarms = signInAlarms(entries, chosen?.account ?? DEFAULT_LOGIN);
  const needs = alarms.map((entry) => ({ entry, need: signInNeed(entry) }));
  const keyOf = ({ entry, need }) => `${entry.name}: ${need.what}`;
  const now = new Set(needs.map(keyOf));
  for (const key of askedSignIns) if (!now.has(key)) askedSignIns.delete(key);
  if (!vscode.window.state?.focused) return;
  for (const one of needs) {
    if (askedSignIns.has(keyOf(one))) continue;
    askedSignIns.add(keyOf(one));
    const { entry, need } = one;
    const builtin = entry.name === DEFAULT_LOGIN;
    const who = builtin ? "Your default login" : `"${entry.name}"`;
    const how = `${need.as ? `Sign in as ${need.as}` : "Sign in again"}${builtin ? ", with /login in Claude Code" : ""}.`;
    const text = `${who} needs you: ${need.what.toLowerCase()}. ${how}`;
    const answer = await vscode.window.showWarningMessage(text, ...(builtin ? [] : ["Sign in"]));
    if (answer === "Sign in") signIn(entry.name);
  }
}

/** Join requests already asked about in this window, so each is asked once. */
const askedJoins = new Set();

/**
 * Ask about each machine waiting to join that this window has not asked about:
 * its name and the code its own screen shows, Allow or Deny. The code is the
 * check that the request is the one the person just made on that machine.
 */
async function offerJoins(sync) {
  const waiting = Array.isArray(sync?.pending) ? sync.pending : [];
  for (const request of waiting) {
    if (askedJoins.has(request.machine)) continue;
    askedJoins.add(request.machine);
    const code = `${request.code.slice(0, 3)} ${request.code.slice(3)}`;
    const answer = await vscode.window.showInformationMessage(
      `"${request.label}" asks to sync your zclaude profiles. Allow it only if its screen shows ${code}.`,
      { modal: true },
      `Allow (${code})`,
      "Deny",
    );
    // Several machines can ask at once: the request's own id, where the record carries one.
    const named = { name: request.machine, requestId: request.requestId };
    if (answer === "Deny") await change("POST", "sync/deny", named, `refuse ${request.label}`);
    else if (answer?.startsWith("Allow") && (await change("POST", "sync/approve", named, `approve ${request.label}`)))
      tell(`${request.label} is approved; it syncs within a few seconds.`);
  }
}

module.exports = { announceMoves, askSignIns, offerJoins };
