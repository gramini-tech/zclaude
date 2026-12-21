// The status bar: the account item and the mode item, the refresh that fills them from
// the daemon, and how each way the daemon can fail is shown and said.
//
// The account item is on screen before anything is asked of the daemon and stays there
// whatever happens: a badge that says something is wrong beats one that is not there.

"use strict";

const vscode = require("vscode");
const { CLAUDE_CODE_EXTENSION, busyByName, claudeMissing, claudeMissingPanel, selection } = require("./accounts.js");
const { PROBLEMS, hoverPanel, statusBarText } = require("./hover.js");
const {
  change,
  isDown,
  optional,
  readAccounts,
  readBusy,
  readEntries,
  readRanking,
  readRoles,
  readRouter,
  readSync,
} = require("./calls.js");
const { settle } = require("./migrate.js");
const { announceMoves, offerJoins } = require("./notices.js");
const { reportTooOld } = require("./terminal.js");
const { state, folder, sayOutage, log, tell } = require("./host.js");

/** The permission mode new sessions start in, what it means, and the next one. */
async function readMode() {
  const mode = await optional("mode");
  return mode?.mode ? mode : null;
}

const MODE_ICONS = Object.freeze({ claude: "$(gear)", auto: "$(shield)", edits: "$(edit)", bypass: "$(warning)" });

/** Show the mode on its item. */
async function refreshMode() {
  if (!state.modeItem) return;
  let mode = null;
  try {
    mode = await readMode();
  } catch (error) {
    log(`mode: ${error.message}`);
  }
  if (!mode) {
    conceal(state.modeItem);
    return;
  }
  const text = `${MODE_ICONS[mode.mode] ?? ""} ${mode.mode}`.trim();
  const hover = [`**Permission mode: ${mode.mode}**`, "", mode.text, "", `Click to switch to **${mode.next}**.`].join(
    "\n",
  );
  if (state.modeItem.text !== text) state.modeItem.text = text;
  if (state.modeItem.tooltip?.value !== hover) state.modeItem.tooltip = new vscode.MarkdownString(hover);
  reveal(state.modeItem);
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
      await change("PUT", "mode", { mode: "claude" }, "change the permission mode");
      await refreshMode();
      return;
    }
  }
  if (await change("PUT", "mode", { mode: mode.next }, "change the permission mode")) await refreshMode();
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

/** Which problem an error is: a zclaude with no daemon API, none answering, or one that answered something else. */
function problemOf(error) {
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
 * @param {string | null} markdown the hover, or null for a plain-text tooltip left as it is
 */
function paint(item, text, markdown) {
  if (item.text !== text) item.text = text;
  if (markdown === null) return;
  const current = item.tooltip;
  if (typeof current === "string" || current?.value !== markdown) item.tooltip = panel(markdown);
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

/** The item, saying what keeps the accounts off it: not answering, no API, or a read that failed. */
function showProblem(problem, error) {
  const detail = problem === PROBLEMS.failed ? `${error.message}${error.hint ? ` ${error.hint}` : ""}` : null;
  paint(state.item, statusBarText({ problem }), hoverPanel({ problem, detail }));
  if (state.modeItem) conceal(state.modeItem);
  if (problem === PROBLEMS.down) sayOutage(error);
}

/**
 * Update the item. It is already on screen by the time this runs, and it stays
 * there whatever happens here: a badge that says something is wrong beats one
 * that is not there.
 *
 * Every read is served by the daemon from what it caches for a minute, which
 * is why this can run on every event and every window focus.
 */
async function refreshStatusBar({ force = false } = {}) {
  if (!state.item) return;
  reveal(state.item);
  try {
    if (await state.daemon.lacksApi()) {
      showProblem(PROBLEMS.update);
      return;
    }
    const [{ entries }, sessions, read, router, sync, ranking, roles] = await Promise.all([
      readEntries({ force }),
      readBusy(),
      readAccounts(),
      readRouter(),
      readSync(),
      readRanking(),
      readRoles(),
    ]);
    const busy = busyByName(entries, sessions);
    const accounts = read ? await settle(read, entries) : null;
    const chosen = accounts ? selection(accounts, folder()) : null;
    const editorClaude = Boolean(vscode.extensions.getExtension(CLAUDE_CODE_EXTENSION));
    paint(
      state.item,
      entries.length > 0 ? statusBarText({ entries, chosen, router }) : "zc $(warning)",
      hoverPanel({ entries, chosen, busy, router, sync, ranking, roles, editorClaude }),
    );
    offerJoins(sync).catch((error) => log(`join request: ${error.message}`));
    announceMoves(router);
  } catch (error) {
    if (claudeMissing(error)) {
      // zclaude has nothing to do without Claude Code: say so plainly.
      paint(state.item, "zc $(circle-slash)", claudeMissingPanel());
      return;
    }
    log(`could not read the accounts: ${error.message}`);
    showProblem(problemOf(error), error);
  }
}

/** Refresh both items now. */
function refreshAll() {
  clearTimeout(state.refreshTimer);
  state.refreshTimer = null;
  return Promise.all([refreshStatusBar(), refreshMode()]);
}

/** The events of one burst (a write and its announcement) share one refresh, this long after the first. */
const SETTLE_MS = 150;

/**
 * Announcements that change nothing the items show: a routed request (the
 * daemon sends one a second while work flows; the usage it moves arrives as its
 * own `files` or `ranking` event).
 */
const QUIET_KINDS = new Set(["request"]);

/** Refresh both items once the events of this burst have all arrived. */
function refreshSoon(event) {
  if (QUIET_KINDS.has(event?.kind)) return;
  clearTimeout(state.refreshTimer);
  state.refreshTimer = setTimeout(() => {
    state.refreshTimer = null;
    refreshAll().catch((error) => log(`refresh: ${error.message}`));
  }, SETTLE_MS);
}

/** Say why a command could not run: the daemon is gone (once per outage), or what it refused. */
async function report(error) {
  if (isDown(error)) {
    showProblem(PROBLEMS.down, error);
    return;
  }
  if (error.kind !== "noApi") {
    log(error.stack ?? error.message);
    tell(`zclaude: ${error.message}${error.hint ? ` ${error.hint}` : ""}`, "error");
    return;
  }
  showProblem(PROBLEMS.update);
  await reportTooOld();
}

/** A command whose failures are said rather than left to the editor's own "command failed" notice. */
function command(name, run) {
  return vscode.commands.registerCommand(name, (...args) => Promise.resolve(run(...args)).catch(report));
}

module.exports = { command, cycleMode, problemOf, refreshAll, refreshSoon, refreshStatusBar, report, showProblem };
