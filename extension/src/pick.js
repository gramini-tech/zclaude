// The item's click: the menu, and what each chosen row does.

"use strict";

const vscode = require("vscode");
const { busyByName, selection } = require("./accounts.js");
const { ACTIONS, quickPickItems } = require("./menu.js");
const { change, readAccounts, readBusy, readEntries, readPick, readRouter, readSync } = require("./calls.js");
const { refreshAll, refreshStatusBar } = require("./bar.js");
const { reportTooOld } = require("./terminal.js");
const { killSwitchOff, routerOff, routerOn } = require("./router.js");
const { syncLogin, syncNow, syncOn } = require("./sync.js");
const {
  addProfile,
  lockAccount,
  offerRestart,
  pinHere,
  removeProfile,
  signInNamed,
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
  const [{ entries }, { pick: auto }, sessions, accounts, router, sync] = await Promise.all([
    readEntries(),
    readPick(),
    readBusy(),
    readAccounts(),
    readRouter(),
    readSync(),
  ]);
  const here = folder();
  const busy = busyByName(entries, sessions);
  const current = accounts ? selection(accounts, here) : null;
  const chosen = await vscode.window.showQuickPick(
    quickPickItems({ entries, chosen: current, folder: here, auto, busy, router, sync }),
    {
      title: "zclaude",
      placeHolder: "Pick the account new Claude Code sessions start on, or an action",
      matchOnDescription: true,
    },
  );
  if (!chosen) return;
  await act(chosen, { entries });
}

/** What a chosen row does. */
async function act(chosen, { entries }) {
  switch (chosen.action) {
    case ACTIONS.routerSticky: {
      await routerOn("sticky");
      return;
    }
    case ACTIONS.routerBalanced: {
      await routerOn("balanced");
      return;
    }
    case ACTIONS.routerOff: {
      await routerOff();
      return;
    }
    case ACTIONS.off: {
      await killSwitchOff();
      return;
    }
    case ACTIONS.syncOn: {
      await syncOn();
      return;
    }
    case ACTIONS.syncNow: {
      await syncNow();
      return;
    }
    case ACTIONS.syncLogin: {
      await syncLogin();
      return;
    }
    case ACTIONS.pin: {
      await pinHere();
      return;
    }
    case ACTIONS.unpin: {
      await unpin();
      return;
    }
    case ACTIONS.refresh: {
      await refreshStatusBar({ force: true });
      return;
    }
    case ACTIONS.add: {
      addProfile();
      return;
    }
    case ACTIONS.remove: {
      await removeProfile(entries);
      return;
    }
    case ACTIONS.lock: {
      await lockAccount(undefined, entries);
      return;
    }
    case ACTIONS.unlock: {
      await unlockAccount(undefined, entries);
      return;
    }
    case ACTIONS.console: {
      await openConsole();
      return;
    }
    case ACTIONS.use: {
      if (chosen.here) return;
      if (chosen.needsSignIn) {
        signInNamed(chosen.name);
        return;
      }
      await use(chosen.name);
      break;
    }
    default:
    // A section heading or anything else without an action: nothing to do.
    // (Falling through to `use` once reopened the menu for ever.)
  }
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
