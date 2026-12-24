// cdeck's binary, and the terminal a command that needs one runs in.

"use strict";

const vscode = require("vscode");
const { findBinary } = require("./cli.js");
const { OUTDATED } = require("./hover.js");
const { settings } = require("./calls.js");
const { state, log } = require("./host.js");

function locate() {
  state.binary = findBinary({ setting: settings().get("path", "") });
  return state.binary;
}

/** cdeck's binary was not found: say how to point at it, and open the settings when asked. */
async function reportMissing() {
  const choice = await vscode.window.showWarningMessage(
    "cdeck was not found. Install it, or set cdeck.path.",
    "Open settings",
  );
  if (choice === "Open settings") await vscode.commands.executeCommand("workbench.action.openSettings", "cdeck");
}

/**
 * Run a cdeck command in a terminal of its own, as the terminal's process:
 * no shell in between and nothing typed into one, so a slow or unusual shell
 * start-up cannot swallow it (typing into a fresh shell is how "Set up sync"
 * once did nothing). It opens in the editor area, where it cannot be missed,
 * and stays open on its output when the command ends. Null, after saying why,
 * when there is no cdeck to run.
 * @param {string} title
 * @param {string[]} args
 */
function cdeckTerminal(title, args) {
  if (!locate()) {
    reportMissing().catch(() => {});
    return null;
  }
  log(`terminal: cdeck ${args.join(" ")}`);
  const location = vscode.TerminalLocation ? { location: vscode.TerminalLocation.Editor } : {};
  const terminal = vscode.window.createTerminal({ name: title, shellPath: state.binary, shellArgs: args, ...location });
  terminal.show();
  return terminal;
}

/**
 * Sign one profile in. The flow opens a browser and waits on a code coming back, which an
 * extension has nowhere to host, so the editor opens a terminal with the command in it.
 * @param {string} name
 */
function signInTerminal(name) {
  cdeckTerminal(`cdeck: sign in ${name}`, ["account", "login", name]);
}

/** This cdeck has no daemon API: offer the update rather than just refusing. */
async function reportTooOld() {
  const choice = await vscode.window.showWarningMessage(OUTDATED, "Update cdeck");
  if (choice === "Update cdeck") cdeckTerminal("cdeck: update", ["self", "update"]);
}

module.exports = { locate, reportMissing, reportTooOld, signInTerminal, cdeckTerminal };
