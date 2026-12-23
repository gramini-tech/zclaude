// The item's click: the menu, and what each chosen row does.

"use strict";

const vscode = require("vscode");
const { ACTIONS, quickPickItems } = require("./menu.js");
const { change, readPick, readView } = require("./calls.js");
const { refreshAll } = require("./bar.js");
const { reportTooOld, signInTerminal } = require("./terminal.js");
const { killSwitchOff, routerOff, routerOn } = require("./router.js");
const { syncLogin, syncNow, syncOff, syncOn } = require("./sync.js");
const {
  addProfile,
  lockAccount,
  offerRestart,
  pinHere,
  removeProfile,
  setRoles,
  setRolesMode,
  unlockAccount,
  unpin,
} = require("./profiles.js");
const { openConsole } = require("./panel.js");
const { folder, state } = require("./host.js");

/**
 * The click: a plain list of accounts to pick from.
 *
 * VS Code gives an extension no way to open an anchored popup, so the whole
 * picture lives in the hover and the click does the one thing a QuickPick is
 * good at.
 */
async function pick() {
  if (await state.daemon.lacksApi()) {
    await reportTooOld();
    return;
  }
  const [{ entries, chosen: current, busy, router, sync, roles }, { pick: auto }] = await Promise.all([
    readView(),
    readPick(),
  ]);
  const chosen = await vscode.window.showQuickPick(
    quickPickItems({ entries, chosen: current, folder: folder(), auto, busy, router, sync, roles }),
    {
      title: "zclaude",
      placeHolder: "Pick the account new Claude Code sessions start on, or an action",
      matchOnDescription: true,
    },
  );
  if (!chosen) return;
  await act(chosen, { entries });
}

/**
 * The rows that do one thing whichever row it was: what each runs, given the entries the menu read.
 * @type {Map<string, (entries: Array<object>) => unknown>}
 */
const ROW_ACTIONS = new Map([
  [ACTIONS.routerSticky, () => routerOn("sticky")],
  [ACTIONS.routerBalanced, () => routerOn("balanced")],
  [ACTIONS.routerOff, () => routerOff()],
  [ACTIONS.off, () => killSwitchOff()],
  [ACTIONS.syncOn, () => syncOn()],
  [ACTIONS.syncNow, () => syncNow()],
  [ACTIONS.syncOff, () => syncOff()],
  [ACTIONS.syncLogin, () => syncLogin()],
  [ACTIONS.pin, () => pinHere()],
  [ACTIONS.unpin, () => unpin()],
  [ACTIONS.refresh, () => refreshAll({ force: true })],
  [ACTIONS.add, () => addProfile()],
  [ACTIONS.remove, (entries) => removeProfile(entries)],
  [ACTIONS.lock, (entries) => lockAccount(undefined, entries)],
  [ACTIONS.unlock, (entries) => unlockAccount(undefined, entries)],
  [ACTIONS.setRoles, (entries) => setRoles(undefined, entries)],
  [ACTIONS.rolesMode, () => setRolesMode()],
  [ACTIONS.console, () => openConsole()],
]);

/** What a chosen row does. */
async function act(chosen, { entries }) {
  const run = ROW_ACTIONS.get(chosen.action);
  if (run) {
    await run(entries);
    return;
  }
  // A section heading or anything else without an action does nothing.
  // (Falling through to `use` once reopened the menu for ever.)
  if (chosen.action !== ACTIONS.use) return;
  if (chosen.needsSignIn) {
    signInTerminal(chosen.name);
    return;
  }
  if (chosen.here) return;
  await use(chosen.name);
}

/** The machine's account, for every new session in every window and terminal. */
async function use(name) {
  if (!name) {
    await pick();
    return;
  }
  if (!(await change("POST", "use", { name }, `switch to ${name}`))) return;
  await refreshAll();
  await offerRestart(`New Claude Code sessions start on ${name}.`);
}

module.exports = { pick, use };
