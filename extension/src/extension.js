// A status bar item that shows each account's usage and switches the account
// Claude Code sessions start on, on the whole machine or for one folder, a second
// for the permission mode, and a third that counts the teams that wait for an
// answer or work and asks each question once. The sessions themselves are a chat in the
// side bar, or in tabs of their own (chat.js).
//
// Everything it knows comes from the cdeck daemon's API (api.js), and every
// choice is made by the daemon (`use`, `pin`). The daemon announces each
// change on `api/events`, so the bar, its hover and the mode item refresh when
// something changes, never on a timer, and read only what that change can have moved. How a
// session started in the editor reaches the account cdeck chose is Claude
// Code's `claudeCode.claudeProcessWrapper` user setting, which `setup shims`
// writes (its one writer) and Claude Code reads for every session it starts,
// so nothing here needs a reload. No login is ever touched, and nothing names
// a profile in settings.
//
// This is the entry: it makes the items, registers the commands and starts
// following the daemon. bar.js refreshes; the other modules are the commands.

"use strict";

const vscode = require("vscode");
const { Daemon, follow } = require("./api.js");
const { outageOver, state } = require("./host.js");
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
const { readView, view } = require("./calls.js");
const { VIEW, closeChats, openInTab, putMarked, sideChat, wakeChats } = require("./chat.js");
const { KEPT, keptFiles } = require("./files.js");
const { newSession, sessions } = require("./sessions.js");

/** Claude Code's setting that starts each session through cdeck; `setup shims` writes it. */
const WRAPPER_SETTING = "claudeCode.claudeProcessWrapper";

function activate(context) {
  state.item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  state.item.command = "cdeck.pick";
  state.item.name = "cdeck account";
  state.item.text = "cdeck";
  state.item.tooltip = "cdeck: click to choose the account Claude Code sessions start on";
  // Visible before anything is asked of the daemon. Nothing below this line is
  // allowed to decide whether the item exists.
  state.item.show();
  state.modeItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 99);
  state.modeItem.command = "cdeck.cycleMode";
  state.modeItem.name = "cdeck permission mode";
  state.teamsItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 98);
  state.teamsItem.name = "cdeck sessions";
  // Off screen until a team waits or works (bar.js).
  state.daemon = new Daemon();
  context.subscriptions.push(
    state.item,
    state.modeItem,
    state.teamsItem,
    command("cdeck.cycleMode", () => cycleMode()),
    command("cdeck.sessions", (id) => sessions(id)),
    command("cdeck.newSession", () => newSession()),
    command("cdeck.chatTab", () => openInTab()),
    command("cdeck.putMarked", () => putMarked()),
    vscode.window.registerWebviewViewProvider(VIEW, sideChat(context.workspaceState), {
      webviewOptions: { retainContextWhenHidden: true },
    }),
    vscode.workspace.registerTextDocumentContentProvider(KEPT, keptFiles),
    command("cdeck.pick", () => pick()),
    command("cdeck.refresh", () => refreshAll({ force: true })),
    command("cdeck.use", (name) => use(name)),
    command("cdeck.pinHere", (name) => pinHere(name)),
    command("cdeck.unpin", () => unpin()),
    command("cdeck.install", () => installShims()),
    command("cdeck.routerOn", async () => {
      const mode = await vscode.window.showQuickPick(
        [
          { label: "sticky", description: "each session on its own account; subagents on your alternates" },
          { label: "balanced", description: "the main agent spread across your accounts by the room each has" },
        ],
        { placeHolder: "How should the router treat your Anthropic accounts?" },
      );
      if (mode) await routerOn(mode.label);
    }),
    command("cdeck.routerOff", () => routerOff()),
    command("cdeck.off", () => killSwitchOff()),
    command("cdeck.on", () => killSwitchOn()),
    command("cdeck.fleet", () => openConsole({ hash: "#fleet" })),
    command("cdeck.signIn", (name) => signInTerminal(name)),
    command("cdeck.add", () => addProfile()),
    command("cdeck.remove", async () => removeProfile((await readView()).entries)),
    command("cdeck.lock", (name) => lockAccount(name)),
    command("cdeck.unlock", (name) => unlockAccount(name)),
    command("cdeck.setRoles", (name) => setRoles(name)),
    command("cdeck.rolesMode", () => setRolesMode()),
    command("cdeck.openConsole", () => openConsole()),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration(WRAPPER_SETTING) || event.affectsConfiguration("cdeck.showUsage")) refreshAll();
      // From memory: a question turned back on is asked for.
      if (event.affectsConfiguration("cdeck.askInEditor")) refresh();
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
      outageOver();
      refreshAll();
      wakeChats();
    },
  });
}

/** Stop following the daemon and let the pending refresh go. */
function stop() {
  state.events?.stop();
  state.events = null;
  state.panel?.tab.dispose();
  closeChats();
  clearTimeout(state.refreshTimer);
  state.refreshTimer = null;
  outageOver();
}

function deactivate() {
  stop();
  state.item?.dispose();
  state.modeItem?.dispose();
  state.teamsItem?.dispose();
  state.output?.dispose();
}

module.exports = { activate, deactivate };
