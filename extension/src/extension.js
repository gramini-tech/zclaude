// A status bar item that shows each account's usage and switches the account
// Claude Code sessions start on, on the whole machine or for one folder.
//
// Everything it knows comes from the zclaude daemon's API (api.js), and every
// choice is made by the daemon (`use`, `pin`). The daemon announces each
// change on `api/events`, so the bar, its hover and the mode item refresh when
// something changes, never on a timer, and read only what that change can have moved. How a
// session started in the editor reaches the account zclaude chose is Claude
// Code's `claudeCode.claudeProcessWrapper` user setting, which `setup shims`
// writes (its one writer) and Claude Code reads for every session it starts,
// so nothing here needs a reload. No login is ever touched, and nothing names
// a profile in settings.
//
// This is the entry: it makes the two items, registers the commands and starts
// following the daemon. bar.js refreshes; the other modules are the commands.

"use strict";

const vscode = require("vscode");
const { Daemon, follow } = require("./api.js");
const { state } = require("./host.js");
const { command, cycleMode, problemOf, refresh, refreshAll, refreshSoon, showProblem } = require("./bar.js");
const { pick, use } = require("./pick.js");
const {
  addProfile,
  installShims,
  lockAccount,
  pinHere,
  removeProfile,
  setRoles,
  setRolesMode,
  unlockAccount,
  unpin,
} = require("./profiles.js");
const { openConsole } = require("./panel.js");
const { signInTerminal } = require("./terminal.js");
const { killSwitchOff, killSwitchOn, routerOff, routerOn } = require("./router.js");
const { syncLogin, syncNow, syncOff, syncOn } = require("./sync.js");
const { readView, view } = require("./calls.js");

/** Claude Code's setting that starts each session through zclaude; `setup shims` writes it. */
const WRAPPER_SETTING = "claudeCode.claudeProcessWrapper";

function activate(context) {
  state.item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  state.item.command = "zclaude.pick";
  state.item.name = "zclaude account";
  state.item.text = "zc";
  state.item.tooltip = "zclaude: click to choose the account Claude Code sessions start on";
  // Visible before anything is asked of the daemon. Nothing below this line is
  // allowed to decide whether the item exists.
  state.item.show();
  state.modeItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 99);
  state.modeItem.command = "zclaude.cycleMode";
  state.modeItem.name = "zclaude permission mode";
  state.daemon = new Daemon();
  context.subscriptions.push(
    state.item,
    state.modeItem,
    command("zclaude.cycleMode", () => cycleMode()),
    command("zclaude.pick", () => pick()),
    command("zclaude.refresh", () => refreshAll({ force: true })),
    command("zclaude.use", (name) => use(name)),
    command("zclaude.pinHere", (name) => pinHere(name)),
    command("zclaude.unpin", () => unpin()),
    command("zclaude.install", () => installShims()),
    command("zclaude.routerOn", async () => {
      const mode = await vscode.window.showQuickPick(
        [
          { label: "sticky", description: "each session on its own account; subagents on your alternates" },
          { label: "balanced", description: "the main agent spread across your accounts by the room each has" },
        ],
        { placeHolder: "How should the router treat your Anthropic accounts?" },
      );
      if (mode) await routerOn(mode.label);
    }),
    command("zclaude.routerOff", () => routerOff()),
    command("zclaude.off", () => killSwitchOff()),
    command("zclaude.on", () => killSwitchOn()),
    command("zclaude.syncOn", () => syncOn()),
    command("zclaude.syncLogin", () => syncLogin()),
    command("zclaude.syncNow", () => syncNow()),
    command("zclaude.syncOff", () => syncOff()),
    command("zclaude.signIn", (name) => signInTerminal(name)),
    command("zclaude.add", () => addProfile()),
    command("zclaude.remove", async () => removeProfile((await readView()).entries)),
    command("zclaude.lock", (name) => lockAccount(name)),
    command("zclaude.unlock", (name) => unlockAccount(name)),
    command("zclaude.setRoles", (name) => setRoles(name)),
    command("zclaude.rolesMode", () => setRolesMode()),
    command("zclaude.openConsole", () => openConsole()),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration(WRAPPER_SETTING) || event.affectsConfiguration("zclaude.showUsage")) refreshAll();
    }),
    vscode.window.onDidChangeWindowState((window) => {
      // Redraws from memory, so the reset times are right for now; it reads only what is stale.
      if (window.focused) refresh();
    }),
    {
      dispose: stop,
    },
  );
  // The daemon's announcements drive every refresh; the first connection is
  // itself a refresh, and so is each one after an outage. Nothing is polled.
  state.events = follow({
    onEvent: refreshSoon,
    onDown: (error) => {
      view().forget();
      // A daemon with no API answers 404 to the stream: that is the update state, not an outage.
      if (state.item) showProblem(problemOf(error), error);
    },
    onUp: () => {
      state.outageSaid = false;
      refreshAll();
    },
  });
}

/** Stop following the daemon and let the pending refresh go. */
function stop() {
  state.events?.stop();
  state.events = null;
  state.panel?.dispose();
  clearTimeout(state.refreshTimer);
  state.refreshTimer = null;
}

function deactivate() {
  stop();
  state.item?.dispose();
  state.output?.dispose();
}

module.exports = { activate, deactivate };
