// The console in an editor tab: every page of the daemon, with its menu (frame.js holds it).
// One panel at a time: the command again mints a fresh link and reloads it.

"use strict";

const vscode = require("vscode");
const { Frame } = require("./frame.js");
const { log, state, tell } = require("./host.js");

const VIEW_TYPE = "cdeck.console";

/**
 * How a webview tab is made: its frame inherits the webview's sandbox, so without scripts the page's own
 * scripts and forms are refused.
 */
const TAB = { enableScripts: true, retainContextWhenHidden: true };

/** An error of the daemon, in one line with what helps. */
const reason = (error) => `${error.message}${error.hint ? ` ${error.hint}` : ""}`;

/** The console's tab, made when there is none. */
function consoleTab() {
  if (state.panel) return state.panel;
  const tab = vscode.window.createWebviewPanel(VIEW_TYPE, "cdeck", vscode.ViewColumn.Active, TAB);
  state.panel = { tab, frame: new Frame(tab.webview) };
  tab.onDidDispose(() => {
    state.panel = undefined;
  });
  return state.panel;
}

/**
 * Show the console, in the panel already open or a new one, on a fresh link; `hash` is the page it opens on.
 * @param {{hash?: string}} [options]
 */
async function openConsole({ hash = "" } = {}) {
  let link;
  try {
    link = await state.daemon.mintLink();
  } catch (error) {
    log(`console link: ${error.message}`);
    tell(`Could not open the console: ${reason(error)}`, "error");
    return;
  }
  const { tab, frame } = consoleTab();
  frame.show(link, hash);
  tab.reveal(vscode.ViewColumn.Active);
}

module.exports = { TAB, openConsole, reason };
