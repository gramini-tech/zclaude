// The editor as the rest of the extension sees it: the state every module shares (the
// two status bar items, the daemon, the binary), the output channel, a notification, and
// the folder this window has open.

"use strict";

const vscode = require("vscode");

/**
 * What the modules share. A status bar item and an output channel are per-window
 * singletons, so module state is the shape VS Code expects.
 */
const state = {
  /** The account item, made in `activate` before anything is asked of the daemon. */
  item: undefined,
  /** The second item: the permission mode new sessions start in, which a click cycles. */
  modeItem: undefined,
  /** The third item: how many teams wait for an answer or work, on screen while any does. */
  teamsItem: undefined,
  /** cdeck's binary, found when a command needs to run it. */
  binary: null,
  /** The cdeck output channel, made on the first line logged. */
  output: undefined,
  /** The console's editor tab and its page, `{tab, frame}`, while it is open. */
  panel: undefined,
  /** The side bar's chat, `{view, chat}`, while the editor holds it. */
  side: undefined,
  /** The chats in tabs of their own, each `{tab, chat}`. */
  tabs: new Set(),
  /** What the side bar's chat opens on once the editor has made it, and the marked text that waits for it. */
  wanted: undefined,
  marked: null,
  /** The daemon every read and write goes to. */
  daemon: null,
  /** What the items show, as last read (view.js). */
  view: null,
  /** The questions already asked in this window, by ask id and the session that asked (sessions.js). */
  asked: new Map(),
  /** The teams as last read, which the next question is chosen from. */
  teams: null,
  /** The follower of `api/events`; stopped when the window goes. */
  events: null,
  /** Whether the current outage has been said already (once per outage). */
  outageSaid: false,
  /** Runs out when an outage nobody asked about has lasted long enough to be said. */
  outageTimer: null,
  /** The events of one burst (a write and its announcement) share one refresh, this long after the first. */
  refreshTimer: null,
};

/** The folder a Claude Code session in this window starts in, or null. */
function folder() {
  const folders = vscode.workspace.workspaceFolders;
  return Array.isArray(folders) && folders.length > 0 ? folders[0].uri.fsPath : null;
}

/**
 * Say something, without waiting to be acknowledged: showInformationMessage
 * resolves when the notification is dismissed, not when it appears.
 */
function tell(message, kind = "info") {
  const show = kind === "error" ? vscode.window.showErrorMessage : vscode.window.showInformationMessage;
  Promise.resolve(show(message)).catch(() => {});
}

/**
 * Say the daemon is gone, once per outage: a notification with what starts it.
 * The bar carries the same words, so whoever misses the notification still
 * reads them there.
 */
function sayOutage(error) {
  if (state.outageSaid) return;
  clearTimeout(state.outageTimer);
  state.outageSaid = true;
  const sentence = error.message.endsWith(".") ? error.message : `${error.message}.`;
  tell(`${sentence} ${error.hint ?? ""}`.trim(), "warning");
}

/** An update or a restart is over well within this; a daemon that is gone stays gone. */
const RESTART_MS = 15_000;

/** The daemon went away and nobody asked for anything: the bar shows it now, a notice only if it lasts. */
function outageBegan(error) {
  if (state.outageSaid || state.outageTimer) return;
  state.outageTimer = setTimeout(() => sayOutage(error), RESTART_MS);
  state.outageTimer.unref?.();
}

/** The daemon is back, or the window goes: the next outage is a new one. */
function outageOver() {
  clearTimeout(state.outageTimer);
  state.outageTimer = null;
  state.outageSaid = false;
}

/** One line in the cdeck output channel, made here on the first call. */
function log(text) {
  state.output ??= vscode.window.createOutputChannel("cdeck");
  state.output.appendLine(text.trimEnd());
}

module.exports = { folder, log, outageBegan, outageOver, sayOutage, state, tell };
