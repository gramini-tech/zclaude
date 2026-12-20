// What a refresh says out loud: the router moving a session to another organization,
// and a machine asking to join sync.

"use strict";

const vscode = require("vscode");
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

module.exports = { announceMoves, offerJoins };
