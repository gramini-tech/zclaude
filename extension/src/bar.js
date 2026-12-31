// The status bar: the account item, the mode item and the sessions item, the refresh that fills
// them from the daemon, and how each way the daemon can fail is shown and said.
//
// The account item is on screen before anything is asked of the daemon and stays there
// whatever happens: a badge that says something is wrong beats one that is not there.

"use strict";

const vscode = require("vscode");
const { CLAUDE_CODE_EXTENSION, DEFAULT_LOGIN, claudeMissing, signInAlarms } = require("./accounts.js");
const { PROBLEMS, hoverPanel, statusBarText } = require("./hover.js");
const { change, isDown, readMode, readView, view } = require("./calls.js");
const { announceMoves, askSignIns, offerJoins } = require("./notices.js");
const { askQuestions } = require("./sessions.js");
const { hoverOf, itemText, nameOf, tallyOf } = require("./teams.js");
const { reportTooOld, signInTerminal } = require("./terminal.js");
const { state, outageBegan, sayOutage, log, tell } = require("./host.js");

const MODE_ICONS = Object.freeze({ claude: "$(gear)", auto: "$(shield)", edits: "$(edit)", bypass: "$(warning)" });

/** Show the permission mode on its item, or hide the item when the daemon gives none. */
function paintMode(mode) {
  if (!state.modeItem) return;
  if (!mode) {
    conceal(state.modeItem);
    return;
  }
  const hover = [`**Permission mode: ${mode.mode}**`, mode.text, `Click to switch to **${mode.next}**.`].join("\n\n");
  paint(state.modeItem, `${MODE_ICONS[mode.mode] ?? ""} ${mode.mode}`.trim(), hover);
  reveal(state.modeItem);
}

/**
 * Show how many teams wait for an answer or work on the third item, coloured as an error while
 * one waits, and hide it while none does. One click opens the team that has waited longest, or the
 * list when none waits. A daemon without the list (`null`) shows nothing.
 * @param {Array<any> | null} rows the teams of `GET machines`
 */
function paintTeams(rows) {
  const item = state.teamsItem;
  if (!item) return;
  const tally = tallyOf(rows);
  const text = itemText(tally);
  if (!text) {
    conceal(item);
    return;
  }
  const first = tally.waiting[0];
  const click = first
    ? { command: "cdeck.sessions", title: "Open the team", arguments: [nameOf(first.lead)] }
    : "cdeck.sessions";
  // The click is set only when the team it opens changes: an assignment redraws the item.
  if (JSON.stringify(item.command) !== JSON.stringify(click)) item.command = click;
  paint(item, text, hoverOf(tally));
  raise(item, tally.waiting.length > 0);
  reveal(item);
}

/**
 * The click: the next mode. Switching into bypass asks first, the way turning
 * the router on does, because it turns every prompt and check off.
 */
async function cycleMode() {
  const mode = await readMode();
  if (!mode) return;
  if (mode.next === "bypass") {
    const answer = await vscode.window.showWarningMessage(
      "Start new sessions with bypass permissions? Nothing asks and nothing is checked, for any model.",
      { modal: true },
      "Switch to bypass",
      "Skip to the next mode",
    );
    if (!answer) return;
    if (answer !== "Switch to bypass") {
      await setMode("claude");
      return;
    }
  }
  await setMode(mode.next);
}

/** Write the mode, and show it. */
async function setMode(mode) {
  if (await change("PUT", "mode", { mode }, "change the permission mode")) await refreshAll();
}

/** A hover that may carry HTML and command links, which a plain one may not. */
function panel(markdown) {
  const text = new vscode.MarkdownString(markdown);
  // VS Code sanitises it to a safe subset, which html.js writes within.
  text.supportHtml = true;
  // Only for the command: links this extension writes into its own hover.
  text.isTrusted = true;
  return text;
}

/** Which problem an error is, of those hover.js can show. */
function problemOf(error) {
  if (claudeMissing(error)) return PROBLEMS.noClaude;
  if (error.kind === "noApi") return PROBLEMS.update;
  return isDown(error) ? PROBLEMS.down : PROBLEMS.failed;
}

/**
 * Put text and a hover on a status bar item, touching only what changed. Every
 * assignment makes VS Code redraw the item and rebuild an open hover, so an
 * unchanged refresh must assign nothing (owner, 21 Dec: the extension
 * flickered on every live update).
 * @param {import("vscode").StatusBarItem} item
 * @param {string} text
 * @param {string} hover
 */
function paint(item, text, hover) {
  if (item.text !== text) item.text = text;
  const current = item.tooltip;
  if (typeof current === "string" || current?.value !== hover) item.tooltip = panel(hover);
}

/** Colour an item as an error while something needs the person, and plain again after. */
function raise(item, needed) {
  if (Boolean(item.backgroundColor) === needed) return;
  item.backgroundColor = needed ? new vscode.ThemeColor("statusBarItem.errorBackground") : undefined;
}

/** Whether each item is on screen, as this module last set it. */
const shown = new WeakMap();

/** Show an item unless it already is: `show` redraws even when nothing changed. */
function reveal(item) {
  if (shown.get(item) === true) return;
  shown.set(item, true);
  item.show();
}

/** Hide an item unless it already is. */
function conceal(item) {
  if (shown.get(item) === false) return;
  shown.set(item, false);
  item.hide();
}

/** The item, saying what keeps the accounts off it. */
function showProblem(problem, error = null) {
  const detail = error ? [error.message, error.hint].filter(Boolean).join(" ") : null;
  paint(state.item, statusBarText({ problem }), hoverPanel({ problem, detail }));
  // The colour belongs to a login that needs someone, which nothing can say now.
  raise(state.item, false);
  if (state.modeItem) conceal(state.modeItem);
  if (state.teamsItem) conceal(state.teamsItem);
  if (problem === PROBLEMS.down) outageBegan(error);
}

/**
 * Bring the items up to date, reading only what is stale. The account item is on screen by
 * the time this runs and stays there whatever happens here: a badge that says something is
 * wrong beats one that is not there.
 */
async function refresh() {
  if (!state.item) return;
  reveal(state.item);
  try {
    if (await state.daemon.lacksApi()) {
      showProblem(PROBLEMS.update);
      return;
    }
    const { mode, teams, ...accounts } = await readView();
    const editorClaude = Boolean(vscode.extensions.getExtension(CLAUDE_CODE_EXTENSION));
    paint(state.item, statusBarText(accounts), hoverPanel({ ...accounts, editorClaude }));
    raise(state.item, signInAlarms(accounts.entries, accounts.chosen?.account ?? DEFAULT_LOGIN).length > 0);
    askSignIns(accounts, signInTerminal).catch((error) => log(`sign-in notice: ${error.message}`));
    paintMode(mode);
    paintTeams(teams);
    askQuestions(teams).catch((error) => log(`question: ${error.message}`));
    offerJoins(accounts.fleet).catch((error) => log(`join request: ${error.message}`));
    announceMoves(accounts.router);
  } catch (error) {
    log(`could not read the accounts: ${error.message}`);
    showProblem(problemOf(error), error);
  }
}

/** Read everything again, now; `force` has the daemon look each account's usage up again too. */
function refreshAll(options) {
  clearTimeout(state.refreshTimer);
  state.refreshTimer = null;
  view().forget(options);
  return refresh();
}

/** The events of one burst (a write and its announcement) share one refresh, this long after the last. */
const SETTLE_MS = 150;

/** An announcement arrived: once its burst has settled, read what it can have changed. */
function refreshSoon(event) {
  if (!view().heard(event)) return;
  clearTimeout(state.refreshTimer);
  state.refreshTimer = setTimeout(() => {
    state.refreshTimer = null;
    refresh();
  }, SETTLE_MS);
}

/** Say why a command could not run: the daemon is gone (once per outage), or what it refused. */
async function report(error) {
  if (isDown(error)) {
    showProblem(PROBLEMS.down, error);
    sayOutage(error);
    return;
  }
  if (error.kind !== "noApi") {
    log(error.stack ?? error.message);
    tell(`cdeck: ${error.message}${error.hint ? ` ${error.hint}` : ""}`, "error");
    return;
  }
  showProblem(PROBLEMS.update);
  await reportTooOld();
}

/** A command whose failures are said rather than left to the editor's own "command failed" notice. */
function command(name, run) {
  return vscode.commands.registerCommand(name, (...args) => Promise.resolve(run(...args)).catch(report));
}

module.exports = {
  command,
  cycleMode,
  paintTeams,
  problemOf,
  refresh,
  refreshAll,
  refreshSoon,
  report,
  showProblem,
};
