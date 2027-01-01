// What a refresh says out loud: the router moving a session to another organization,
// a machine that asks to join the fleet, and this machine on its way into one.

"use strict";

const vscode = require("vscode");
const { DEFAULT_LOGIN, signInAlarms, signInNeed } = require("./accounts.js");
const { change } = require("./calls.js");
const { tell } = require("./host.js");
const { clock } = require("./usage.js");

/** The last move across organizations this window has seen; the first read only sets it. */
let movesSeen = null;

/**
 * Say when the router moved a session to an account in another organization,
 * and whether that worked (\`cdeck router status\` keeps the tally). Each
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
    tell(`cdeck: ${what}. It worked${dropped}.`);
  } else tell(`cdeck: ${what}. It failed: HTTP ${last.status}${last.error ? `, ${last.error}` : ""}.`, "error");
}

/** The sign-ins already asked for in this window, by account and what is wrong; one that was made is forgotten. */
const askedSignIns = new Set();

/**
 * Say that an account needs signing in again, once for each time it does: which account, what is
 * wrong and who to sign in as, with the button that does it. Without this the first sign of a dead
 * login was Claude Code's own sign-in page, which names no account (owner, 23 Dec: signed in to the
 * wrong one). A sign-in that ends within days is said before it does. Only the window in front speaks.
 */
async function askSignIns({ entries, chosen }, signIn) {
  const alarms = signInAlarms(entries, chosen?.account ?? DEFAULT_LOGIN);
  const needs = alarms.map((entry) => {
    const { what, as } = signInNeed(entry);
    return { entry, what: what.toLowerCase(), as };
  });
  for (const entry of entries) {
    if (signInNeed(entry) || !entry.loginEndsSoon) continue;
    needs.push({ entry, what: `its sign-in ends ${clock(entry.loginEndsAt)}`, as: entry.boundTo });
  }
  const keyOf = ({ entry, what }) => `${entry.name}: ${what}`;
  const now = new Set(needs.map(keyOf));
  for (const key of askedSignIns) if (!now.has(key)) askedSignIns.delete(key);
  if (!vscode.window.state?.focused) return;
  for (const one of needs) {
    if (askedSignIns.has(keyOf(one))) continue;
    askedSignIns.add(keyOf(one));
    const { entry, what, as } = one;
    const builtin = entry.name === DEFAULT_LOGIN;
    const who = builtin ? "Your default login" : `"${entry.name}"`;
    const how = `${as ? `Sign in as ${as}` : "Sign in again"}${builtin ? ", with /login in Claude Code" : ""}.`;
    const text = `${who} needs you: ${what}. ${how}`;
    const answer = await vscode.window.showWarningMessage(text, ...(builtin ? [] : ["Sign in"]));
    if (answer === "Sign in") signIn(entry.name);
  }
}

/** The questions about joining already asked in this window, so each is asked once. */
const askedJoins = new Set();

const spaced = (digits) => `${String(digits).slice(0, 3)} ${String(digits).slice(3)}`;

/** One question with two answers: true, false, or null when the person gave none or had been asked. */
async function askOnce(key, text, yes, no) {
  if (askedJoins.has(key)) return null;
  askedJoins.add(key);
  const answer = await vscode.window.showInformationMessage(text, { modal: true }, yes, no);
  return answer === yes || (answer === no ? false : null);
}

/**
 * Ask about each machine that wants to join and that this window has not asked about, and, while
 * this machine itself joins, whether the other side shows the same digits. They are what tells
 * the machine in front of the person from a stranger's.
 */
async function offerJoins(fleet) {
  for (const knock of fleet?.knocks ?? []) {
    const accept = await askOnce(
      knock.id,
      `"${knock.label}" asks to join ${fleet.name}. Accept it only if its screen shows ${spaced(knock.digits)} too: it gets every login and key of the fleet.`,
      "Accept",
      "Refuse",
    );
    if (accept === null) continue;
    const what = `${accept ? "accept" : "refuse"} ${knock.label}`;
    const isTaken = await change("POST", `fleet/knocks/${encodeURIComponent(knock.id)}`, { accept }, what);
    if (isTaken && accept) tell(`${knock.label} is accepted. It is in once its own screen says that the digits match.`);
  }
  const joining = fleet?.joining;
  if (!joining?.confirm) return;
  const yes = await askOnce(
    `${joining.fleet} ${joining.digits}`,
    `${joining.host} shows a machine that asks to join ${joining.fleet}, with six digits. Here they are ${spaced(joining.digits)}.`,
    "They are the same",
    "They differ",
  );
  if (yes !== null) await change("POST", "fleet/confirm", { yes }, "answer");
}

module.exports = { announceMoves, askSignIns, offerJoins };
