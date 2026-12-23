// zclaude's binary, and the terminal a command that needs one runs in.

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

/** zclaude's binary was not found: say how to point at it, and open the settings when asked. */
async function reportMissing() {
  const choice = await vscode.window.showWarningMessage(
    "zclaude was not found. Install it, or set zclaude.path.",
    "Open settings",
  );
  if (choice === "Open settings") await vscode.commands.executeCommand("workbench.action.openSettings", "zclaude");
}

/**
 * Run a zclaude command in a terminal of its own, as the terminal's process:
 * no shell in between and nothing typed into one, so a slow or unusual shell
 * start-up cannot swallow it (typing into a fresh shell is how "Set up sync"
 * once did nothing). It opens in the editor area, where it cannot be missed,
 * and stays open on its output when the command ends. Null, after saying why,
 * when there is no zclaude to run.
 * @param {string} title
 * @param {string[]} args
 */
function zclaudeTerminal(title, args) {
  if (!locate()) {
    reportMissing().catch(() => {});
    return null;
  }
  log(`terminal: zclaude ${args.join(" ")}`);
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
  zclaudeTerminal(`zclaude: sign in ${name}`, ["account", "login", name]);
}

/** This zclaude has no daemon API: offer the update rather than just refusing. */
async function reportTooOld() {
  const choice = await vscode.window.showWarningMessage(OUTDATED, "Update zclaude");
  if (choice === "Update zclaude") zclaudeTerminal("zclaude: update", ["self", "update"]);
}

module.exports = { locate, reportMissing, reportTooOld, signInTerminal, zclaudeTerminal };
