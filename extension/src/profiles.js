// The commands that change which account sessions start on, or which profiles there
// are: a folder's pin, the shims that make the editor follow, and signing in, adding and
// removing a profile.

"use strict";

const vscode = require("vscode");
const { DEFAULT_LOGIN, profilesOf } = require("./accounts.js");
const { ask, change, readEntries, readRoles } = require("./calls.js");
const { assignable, modeChoices, roleChoices } = require("./roles.js");
const { refreshAll } = require("./bar.js");
const { zclaudeTerminal } = require("./terminal.js");
const { folder, tell } = require("./host.js");
const { durations, isManual, lockBody, lockedLine, unlockQuestion } = require("./lock.js");

/** Pin the open folder to an account, asked for when not given. */
async function pinHere(name) {
  const here = folder();
  if (!here) {
    tell("Open a folder first: a pin belongs to a folder.");
    return;
  }
  let chosen = name;
  if (!chosen) {
    const { entries } = await readEntries();
    chosen = await vscode.window.showQuickPick(
      entries.map((entry) => (entry.name === DEFAULT_LOGIN ? DEFAULT_LOGIN : entry.name)),
      { placeHolder: `Pin ${here} to which account?` },
    );
    if (!chosen) return;
  }
  if (!(await change("POST", "pin", { name: chosen, dir: here }, `pin this folder to ${chosen}`))) return;
  await refreshAll();
  await offerRestart(`Claude Code sessions in this folder start on ${chosen}.`);
}

async function unpin() {
  const here = folder();
  if (!here || !(await change("DELETE", `pin?dir=${encodeURIComponent(here)}`, null, "unpin this folder"))) return;
  await refreshAll();
  await offerRestart("This folder follows the machine's account again.");
}

/**
 * Sessions already open keep the account they started on until their process
 * restarts. Restarting the extension host restarts them, and Claude Code's
 * `continueAfterReload` carries each one on from where it was, now on the new
 * account, with its transcript shared between profiles that share history.
 */
async function offerRestart(message) {
  const choice = await vscode.window.showInformationMessage(
    `${message} Open sessions keep their account until they restart.`,
    "Restart sessions now",
  );
  if (choice === "Restart sessions now") await vscode.commands.executeCommand("workbench.action.restartExtensionHost");
}

async function installShims() {
  if (!(await change("POST", "setup/shims", null, "install the claude shims"))) return;
  await refreshAll();
  await offerRestart("Claude Code sessions in this editor now follow `zclaude use`.");
}

/**
 * Sign one profile in, for a row whose login has expired.
 *
 * The flow opens a browser and waits on a code coming back, which an extension
 * has nowhere to host, so the editor opens a terminal with the command typed.
 * @param {string} name
 */
function signInNamed(name) {
  zclaudeTerminal(`zclaude: sign in ${name}`, ["account", "login", name]);
}

/** Signing in needs a browser and a terminal, so this opens one. */
function addProfile() {
  zclaudeTerminal("zclaude: add account", ["account", "add"]);
}

async function removeProfile(entries) {
  const names = profilesOf(entries).map((profile) => profile.name);
  if (names.length === 0) {
    tell("There are no profiles to remove.");
    return;
  }
  const name = await vscode.window.showQuickPick(names, { placeHolder: "Remove which profile?" });
  if (!name) return;
  const confirm = await vscode.window.showWarningMessage(
    `Remove "${name}"? Its login, transcripts and settings are deleted. Shared items are left alone.`,
    { modal: true },
    "Remove",
  );
  const gone =
    confirm === "Remove" && (await change("DELETE", `profiles/${encodeURIComponent(name)}`, null, `remove "${name}"`));
  if (!gone) return;
  await refreshAll();
}

/**
 * Lock an account (the name when a hover link gave one, else asked for): the duration and an
 * optional note, then the daemon takes it out of contention. `entries` is what the menu already read.
 */
async function lockAccount(name, entries) {
  let chosen = name;
  if (!chosen) {
    const free = profilesAndDefault(entries ?? (await readEntries()).entries).filter((entry) => !entry.locked);
    chosen = await vscode.window.showQuickPick(
      free.map((entry) => entry.name),
      { placeHolder: "Lock which account? It takes no new work until you unlock it." },
    );
    if (!chosen) return;
  }
  const duration = await vscode.window.showQuickPick(durations(), { placeHolder: `Lock ${chosen} for how long?` });
  if (!duration) return;
  const why = await vscode.window.showInputBox({
    prompt: `Why is ${chosen} locked? (optional)`,
    placeHolder: "for example: Claude Desktop work",
  });
  // Escape on the note is a cancel; an empty note is not.
  if (why === undefined) return;
  const path = `profiles/${encodeURIComponent(chosen)}/lock`;
  const body = lockBody(duration.forMs, why);
  const locked = await ask("POST", path, body, `lock ${chosen}`);
  if (!locked.ok) return;
  await refreshAll();
  tell(lockedLine(chosen, locked.reply));
}

/** Unlock an account the person locked, after a question naming it. */
async function unlockAccount(name, entries) {
  let chosen = name;
  if (!chosen) {
    const mine = profilesAndDefault(entries ?? (await readEntries()).entries).filter((entry) => isManual(entry.locked));
    chosen = await vscode.window.showQuickPick(
      mine.map((entry) => entry.name),
      { placeHolder: "Unlock which account?" },
    );
    if (!chosen) return;
  }
  const confirm = await vscode.window.showWarningMessage(unlockQuestion(chosen), { modal: true }, "Unlock");
  const unlocked =
    confirm === "Unlock" &&
    (await change("DELETE", `profiles/${encodeURIComponent(chosen)}/lock`, null, `unlock ${chosen}`));
  if (!unlocked) return;
  await refreshAll();
  tell(`${chosen} is unlocked.`);
}

/**
 * Set a profile's roles (the name when a hover link gave one, else asked for): the roles it
 * holds ticked in a list, then one write. An empty choice sets none, which the daemon treats
 * as before roles existed.
 */
async function setRoles(name, entries) {
  const known = entries ?? (await readEntries()).entries;
  let chosen = name;
  if (!chosen) {
    chosen = await vscode.window.showQuickPick(
      assignable(known).map((entry) => entry.name),
      { placeHolder: "Set the roles of which profile?" },
    );
    if (!chosen) return;
  }
  const entry = known.find((one) => one.name === chosen) ?? { name: chosen };
  const picked = await vscode.window.showQuickPick(roleChoices(entry), {
    canPickMany: true,
    placeHolder: `What does ${chosen} do? None means it acts as before roles.`,
  });
  if (!picked) return;
  const roles = picked.map((one) => one.label);
  const done = await ask("PATCH", `profiles/${encodeURIComponent(chosen)}`, { roles }, `set the roles of ${chosen}`);
  if (!done.ok) return;
  await refreshAll();
  tell(roles.length > 0 ? `${chosen} is ${roles.join(", ")}.` : `${chosen} has no role.`);
}

/** Choose how routing uses roles: failover or balance. */
async function setRolesMode() {
  const current = (await readRoles())?.mode ?? null;
  const picked = await vscode.window.showQuickPick(modeChoices(current), {
    placeHolder: "How should routing use roles?",
    matchOnDescription: true,
  });
  if (!picked || picked.mode === current) return;
  const done = await ask("PUT", "roles", { mode: picked.mode }, "set the routing mode");
  if (!done.ok) return;
  await refreshAll();
  tell(`Routing is ${picked.mode}.`);
}

/** The accounts a lock applies to: the default login and every profile that is not a server of your own. */
function profilesAndDefault(entries) {
  return entries.filter((entry) => entry.primary !== false);
}

module.exports = {
  addProfile,
  installShims,
  lockAccount,
  offerRestart,
  pinHere,
  removeProfile,
  setRoles,
  setRolesMode,
  signInNamed,
  unlockAccount,
  unpin,
};
