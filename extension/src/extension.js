// A status bar item that shows each account's usage and picks which account
// this workspace's Claude Code uses.
//
// Everything it knows comes from `zclaude ... --json`. The one thing it writes
// is Claude Code's own `claudeCode.environmentVariables` setting, which is the
// supported way to run one workspace on another login: a profile is its own
// CLAUDE_CONFIG_DIR, and the default login is never touched.

"use strict";

const vscode = require("vscode");

const { findBinary, run, runJson, version } = require("./cli.js");
const {
  ACTIONS,
  DEFAULT_LOGIN,
  configDirOf,
  hoverPanel,
  isSupported,
  outdatedText,
  pinnedProfile,
  profilesOf,
  quickPickItems,
  statusBarText,
  withConfigDir,
  withoutConfigDir,
  zaiRefusal,
} = require("./items.js");

let item;
let binary = null;
let found = null;
let output;

const ENV_SETTING = "environmentVariables";

function settings() {
  return vscode.workspace.getConfiguration("zclaude");
}

function locate() {
  const next = findBinary({ setting: settings().get("path", "") });
  if (next !== binary) found = null; // a different binary is a different version
  binary = next;
  return binary;
}

/**
 * Which zclaude this is, asked once per binary. An install that predates the
 * contract answers every --json call with nothing, which would otherwise show
 * as an empty list and no reason for it.
 */
async function zclaudeVersion() {
  if (!binary) return null;
  found ??= (await version(binary)) ?? "unknown";
  return found === "unknown" ? null : found;
}

/** Offer the update rather than just refusing. */
async function reportTooOld(installed) {
  const choice = await vscode.window.showWarningMessage(outdatedText(installed), "Update zclaude");
  if (choice !== "Update zclaude") return;
  const terminal = vscode.window.createTerminal("zclaude self-update");
  terminal.show();
  terminal.sendText(`${binary} self-update`);
}

/** The default login, then every profile; with usage when asked and allowed. */
async function readEntries({ usage = false, force = false } = {}) {
  if (!binary) return { entries: [], error: "zclaude was not found" };
  const withUsage = usage && settings().get("showUsage", true);
  const { data, error } = await runJson(binary, [
    "list",
    ...(withUsage ? ["--usage"] : []),
    ...(force ? ["--force"] : []),
  ]);
  return Array.isArray(data) ? { entries: data, error: null } : { entries: [], error };
}

/** Which accounts already have something running, counted by profile. */
async function readBusy() {
  if (!binary) return {};
  const { data } = await runJson(binary, ["sessions"]);
  return Array.isArray(data?.byProfile) ? Object.fromEntries(data.byProfile) : {};
}

/** Which profile Auto would launch, and why. */
async function readPick() {
  if (!binary) return { pick: null, error: "zclaude was not found" };
  const { data, error } = await runJson(binary, ["pick"]);
  return { pick: data?.profile ? data : null, error };
}

/**
 * Where this workspace's setting lives. Workspace scope needs a folder or a
 * workspace file open; without one the only place left is the user's settings,
 * which every window shares, and the person is told.
 */
function scope() {
  const folders = vscode.workspace.workspaceFolders;
  const workspace = Array.isArray(folders) && folders.length > 0;
  return {
    target: workspace ? vscode.ConfigurationTarget.Workspace : vscode.ConfigurationTarget.Global,
    workspace,
  };
}

/** The `claudeCode.environmentVariables` array at the scope this extension writes to. */
function readVariables() {
  const inspected = vscode.workspace.getConfiguration("claudeCode").inspect(ENV_SETTING);
  const { workspace } = scope();
  const value = workspace ? inspected?.workspaceValue : inspected?.globalValue;
  return Array.isArray(value) ? value : [];
}

/** What this workspace is pinned to, as the status bar and hover need it. */
function readPinned(entries) {
  const variables = readVariables();
  const pinned = pinnedProfile(variables, entries);
  return { pinned, pinnedDir: pinned ? null : configDirOf(variables) };
}

/** A hover that may carry theme icons and command links, which a plain one may not. */
function panel(markdown) {
  const text = new vscode.MarkdownString(markdown);
  text.supportThemeIcons = true;
  // The table, the bars and the links are HTML; without this the hover shows
  // the markup instead of rendering it. VS Code sanitises it to a safe subset,
  // which is what the bars are drawn within.
  text.supportHtml = true;
  // Only for the command: links this extension writes into its own hover.
  text.isTrusted = true;
  return text;
}

/**
 * Update the item. It is already on screen by the time this runs, and it stays
 * there whatever happens here: a badge that says something is wrong beats one
 * that is not there.
 */
async function refreshStatusBar({ force = false } = {}) {
  if (!item) return;
  item.show();
  if (!locate()) {
    item.text = "zc $(warning)";
    item.tooltip = new vscode.MarkdownString(
      ["**zclaude** was not found.", "", "Install it, or set `zclaude.path`.", "", "Click for the settings."].join(
        "\n",
      ),
    );
    return;
  }
  try {
    const installed = await zclaudeVersion();
    if (!isSupported(installed)) {
      item.text = statusBarText({ version: installed });
      item.tooltip = panel(hoverPanel({ version: installed }));
      return;
    }
    // All of it is cached by zclaude for a minute, which is why this can run
    // on every window focus without becoming a network call each time.
    const [{ entries, error }, busy] = await Promise.all([readEntries({ usage: true, force }), readBusy()]);
    if (error) log(`zclaude list: ${error}`);
    const where = readPinned(entries);
    item.text = entries.length > 0 ? statusBarText({ entries, ...where, version: installed }) : "zc $(warning)";
    item.tooltip = panel(hoverPanel({ entries, ...where, busy, version: installed, error }));
  } catch (error) {
    log(`could not read the accounts: ${error.message}`);
    item.text = "zc $(warning)";
    item.tooltip = panel(
      ["**zclaude** could not be asked about the accounts.", "", "See the zclaude output channel."].join("\n"),
    );
  }
}

/**
 * The click: a plain list of accounts to pick from.
 *
 * VS Code gives an extension no way to open an anchored popup, so the whole
 * picture lives in the hover and the click does the one thing a QuickPick is
 * good at.
 */
async function pick() {
  if (!locate()) {
    const choice = await vscode.window.showWarningMessage(
      "zclaude was not found. Install it, or set zclaude.path.",
      "Open settings",
    );
    if (choice === "Open settings") await vscode.commands.executeCommand("workbench.action.openSettings", "zclaude");
    return;
  }
  const installed = await zclaudeVersion();
  if (!isSupported(installed)) {
    await reportTooOld(installed);
    return;
  }
  const [{ entries }, { pick: auto }, busy] = await Promise.all([readEntries({ usage: true }), readPick(), readBusy()]);
  const { pinned } = readPinned(entries);
  const chosen = await vscode.window.showQuickPick(quickPickItems({ entries, pinned, auto, busy }), {
    title: "Claude Code account for this workspace",
    placeHolder: "Hover the zc item in the status bar for usage",
  });
  if (!chosen) return;
  await act(chosen, { entries });
}

/** What a chosen row does. */
async function act(chosen, { entries }) {
  switch (chosen.action) {
    case ACTIONS.auto: {
      await useAuto(entries);
      return;
    }
    case ACTIONS.useDefault: {
      await useDefault();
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
    default: {
      if (chosen.here) return;
      if (chosen.needsSignIn) {
        signInNamed(chosen.name);
        return;
      }
      await useHere(chosen.name, entries);
    }
  }
}

/**
 * Use whichever account has the most room.
 *
 * The question the Auto row answers in the terminal, asked the same way:
 * zclaude ranks the accounts and this pins the workspace to the winner.
 */
async function useAuto(entries) {
  const { pick: picked, error } = await readPick();
  if (!picked) {
    tell(error ? `Auto could not choose an account: ${error}` : "No account has room right now.");
    return;
  }
  if (picked.profile === DEFAULT_LOGIN) {
    await useDefault();
    return;
  }
  await useHere(picked.profile, entries);
}

/** Write the setting back and say where it went. Returns false when VS Code refused. */
async function writeVariables(next) {
  const { target } = scope();
  try {
    await vscode.workspace.getConfiguration("claudeCode").update(ENV_SETTING, next ?? undefined, target);
    return true;
  } catch (error) {
    log(`could not write claudeCode.${ENV_SETTING}: ${error.message}`);
    tell(`Could not change claudeCode.${ENV_SETTING}: ${error.message}`, "error");
    return false;
  }
}

/** The `use here` link, and the list's pick: pin this workspace to a profile. */
async function useHere(name, knownEntries) {
  if (!name) {
    await pick();
    return;
  }
  if (!locate()) return;
  const entries = knownEntries ?? (await readEntries()).entries;
  const profile = profilesOf(entries).find((entry) => entry.name === name);
  if (!profile) {
    tell(`zclaude has no profile named "${name}".`, "error");
    return;
  }
  if (profile.provider === "zai") {
    tell(zaiRefusal(name));
    return;
  }
  if (!profile.dir) {
    tell(`zclaude did not say where "${name}" lives, so it cannot be used here.`, "error");
    return;
  }
  if (!(await writeVariables(withConfigDir(readVariables(), profile.dir)))) return;
  await refreshStatusBar();
  const alone = scope().workspace ? "" : " No folder is open, so this is set for every window.";
  tell(`This workspace's Claude Code now uses ${name}. Open a new Claude Code tab for it to take effect.${alone}`);
}

/** Put the workspace back on the default login: drop CLAUDE_CONFIG_DIR and nothing else. */
async function useDefault() {
  if (!locate() || !(await writeVariables(withoutConfigDir(readVariables())))) return;
  await refreshStatusBar();
  const alone = scope().workspace ? "" : " No folder is open, so this is set for every window.";
  tell(
    `This workspace's Claude Code now uses your default login. Open a new Claude Code tab for it to take effect.${alone}`,
  );
}

/**
 * Sign one profile in, for a row whose login has expired.
 *
 * The flow opens a browser and waits on a code coming back, which an extension
 * has nowhere to host, so the editor opens a terminal with the command typed.
 * @param {string} name
 */
function signInNamed(name) {
  if (!locate()) return;
  const terminal = vscode.window.createTerminal(`zclaude sign in: ${name}`);
  terminal.show();
  terminal.sendText(`${binary} profile login ${name}`);
}

/** Signing in needs a browser and a terminal, so this opens one. */
function addProfile() {
  if (!locate()) return;
  const terminal = vscode.window.createTerminal("zclaude add");
  terminal.show();
  terminal.sendText(`${binary} add`);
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
  if (confirm !== "Remove") return;
  const result = await run(binary, ["remove", name, "--yes"]);
  if (!result.ok) {
    log(result.stderr || result.stdout);
    tell(`Could not remove "${name}". See the zclaude output.`, "error");
    return;
  }
  // A workspace left pointing at a deleted directory would start Claude Code
  // on an empty login.
  if (readPinned(entries).pinned === name) await writeVariables(withoutConfigDir(readVariables()));
  await refreshStatusBar();
}

/**
 * Say something, without waiting to be acknowledged: showInformationMessage
 * resolves when the notification is dismissed, not when it appears.
 */
function tell(message, kind = "info") {
  const show = kind === "error" ? vscode.window.showErrorMessage : vscode.window.showInformationMessage;
  Promise.resolve(show(message)).catch(() => {});
}

function log(text) {
  output ??= vscode.window.createOutputChannel("zclaude");
  output.appendLine(text.trimEnd());
}

function activate(context) {
  item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  item.command = "zclaude.pick";
  item.name = "zclaude account";
  item.text = "zc";
  item.tooltip = "zclaude: click to choose the Claude Code account for this workspace";
  // Visible before anything is asked of the disk or of zclaude. Nothing below
  // this line is allowed to decide whether the item exists.
  item.show();
  context.subscriptions.push(
    item,
    vscode.commands.registerCommand("zclaude.pick", () => pick()),
    vscode.commands.registerCommand("zclaude.refresh", () => refreshStatusBar({ force: true })),
    vscode.commands.registerCommand("zclaude.useHere", (name) => useHere(name)),
    vscode.commands.registerCommand("zclaude.useDefault", () => useDefault()),
    vscode.commands.registerCommand("zclaude.signIn", (name) => signInNamed(name)),
    vscode.commands.registerCommand("zclaude.add", () => addProfile()),
    vscode.commands.registerCommand("zclaude.remove", async () => removeProfile((await readEntries()).entries)),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration(`claudeCode.${ENV_SETTING}`)) refreshStatusBar().catch(() => {});
    }),
    vscode.window.onDidChangeWindowState((state) => {
      if (state.focused) refreshStatusBar().catch(() => {});
    }),
  );
  refreshStatusBar().catch(() => {});
}

function deactivate() {
  item?.dispose();
  output?.dispose();
}

module.exports = { activate, deactivate };
