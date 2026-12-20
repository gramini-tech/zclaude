// The router and the kill switch: what turns routing on and off, each asked first
// because of what it changes.

"use strict";

const vscode = require("vscode");
const { change, readRouter } = require("./calls.js");
const { refreshAll, report } = require("./bar.js");
const { tell } = require("./host.js");

/**
 * Turn the router on in a mode, after showing what it risks and getting a yes:
 * the CLI's own prompt has no terminal here, so the consent is asked for in a
 * modal with the CLI's own words, then passed on as --yes.
 */
async function routerOn(mode) {
  const router = await readRouter().catch((error) => {
    report(error);
    return null;
  });
  const risk = router?.risk?.[mode] ?? [];
  const answer = await vscode.window.showWarningMessage(
    `Turn the zclaude router on, ${mode}?`,
    { modal: true, detail: risk.join("\n\n") },
    "Turn it on",
  );
  const on =
    answer === "Turn it on" &&
    (await change("POST", "router/on", { balanced: mode === "balanced" }, "turn the router on"));
  if (!on) return;
  await refreshAll();
  tell(`The router is on, ${mode}. Open Claude Code sessions move onto it at their next turn boundary.`);
}

async function routerOff() {
  if (!(await change("POST", "router/off", null, "turn the router off"))) return;
  await refreshAll();
  tell(
    "The router is off. Sessions stay on the account in use and go straight to Anthropic from their next turn boundary.",
  );
}

/**
 * The kill switch (`zclaude off`): every new claude on the default login, as
 * if zclaude were not installed. Asked first, since it removes the editor's
 * process wrapper setting and routing with it; `zclaude.on` puts them back.
 */
async function killSwitchOff() {
  const answer = await vscode.window.showWarningMessage(
    "Turn zclaude off?",
    {
      modal: true,
      detail:
        'Every new Claude Code session, here and in every terminal, starts on your default login as if zclaude were not installed. Routing goes off and the router finishes the sessions still on it. Open sessions here move at their next turn boundary. Profiles stay; "zclaude: Turn zclaude back on" restores the rest.',
    },
    "Turn zclaude off",
  );
  if (answer !== "Turn zclaude off" || !(await change("POST", "off", null, "turn zclaude off"))) return;
  await refreshAll();
  tell("zclaude is off. New sessions start on your default login.");
}

async function killSwitchOn() {
  if (!(await change("POST", "on", null, "turn zclaude back on"))) return;
  await refreshAll();
  tell("zclaude is on again.");
}

module.exports = { killSwitchOff, killSwitchOn, routerOff, routerOn };
