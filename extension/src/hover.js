// The hover: one row per account and one equal column per window, each its percentage and reset
// over a bar as wide as the column, under one line that is both the controls and the titles. Names and percentages are what is read first,
// so only they are full size; the rest is quiet, an icon where one will do, its tooltip in words.
// A sentence appears only when something needs the person. And the panels for when the accounts cannot be shown at all.
//
// It is a hover because that is the only anchored surface an extension has; there is no API to
// open one on a click, so the click opens the menu (menu.js).
//
// Pure: no VS Code, no child processes.

"use strict";

const {
  AUTO,
  CLAUDE_CODE_EXTENSION,
  DEFAULT_LOGIN,
  STATES,
  accountOf,
  defaultEntry,
  inUseBy,
  servedOn,
  shortLabel,
  signInAlarms,
  signInNeed,
} = require("./accounts.js");
const { alarm, button, escapeHtml, icon, link, quiet, tip, unbroken } = require("./html.js");
const { ago, countdown, creditsText, localTime, modelWindows } = require("./usage.js");
const { isManual, lockText } = require("./lock.js");
const { rolesText } = require("./roles.js");

/**
 * What keeps the bar from showing an account: null (nothing does), "down" (no daemon
 * answering), "update" (the zclaude running has no daemon API), "noClaude" (Claude Code is not
 * installed) or "failed" (the daemon could not give the accounts).
 */
const PROBLEMS = Object.freeze({ down: "down", update: "update", noClaude: "noClaude", failed: "failed" });

/** What to say about a zclaude with no daemon API, which the extension reads everything through. */
const OUTDATED = "The zclaude on this machine has no daemon API, which is what this build of the extension reads.";

/** Extra space between two groups of columns, beyond the few pixels a table has by itself. */
const GUTTER = "&nbsp;&nbsp;";

/** The hover for a problem that keeps the accounts off the bar. */
function problemPanel(problem, detail) {
  const lines = {
    [PROBLEMS.down]: [
      `${icon("debug-disconnect")} <b>The zclaude daemon is not answering</b>`,
      "Start it with <code>zclaude setup services</code>. This comes back on its own once it does.",
    ],
    [PROBLEMS.update]: [
      `${icon("warning")} <b>zclaude needs an update</b>`,
      `${OUTDATED} ${link("Update", "Update zclaude in a terminal", "zclaude.pick")}`,
    ],
    [PROBLEMS.noClaude]: [
      `${icon("warning")} <b>Claude Code is not installed on this machine</b>`,
      "Install it, then reload this window:<br><code>curl -fsSL https://claude.ai/install.sh | bash</code>",
    ],
    [PROBLEMS.failed]: [
      `${icon("warning")} <b>zclaude could not read your accounts</b>`,
      `${escapeHtml(detail)}<br>See the zclaude output channel.`,
    ],
  };
  return `<div>${lines[problem].join("<br>")}</div>`;
}

/**
 * @typedef {object} View
 * @property {Array<any>} [entries] every account with its usage reading, the default login first
 * @property {{account: string, pinned: boolean, followed: boolean} | null} [chosen]
 * @property {Record<string, {working: number, total: number}>} [busy]
 * @property {any} [router]
 * @property {any} [sync]
 * @property {any} [roles]
 * @property {boolean} [editorClaude] whether Claude Code's extension is installed here
 */

/**
 * The panel: the controls, the accounts, then what needs the person.
 * @param {View & {problem?: string | null, detail?: string | null, now?: number}} args
 */
function hoverPanel({
  entries = [],
  chosen = null,
  busy = {},
  problem = null,
  detail = null,
  now = Date.now(),
  router = null,
  sync = null,
  roles = null,
  editorClaude = true,
}) {
  if (problem) return problemPanel(problem, detail);
  const rows = foldDefault(entries);
  const models = modelWindows(rows.map((row) => row.entry));
  const windows = windowsOf(models);
  const answering = inUseBy(router);
  const current = chosen?.account ?? DEFAULT_LOGIN;
  const body = rows.map((row) =>
    accountRow(row, { windows, now, busy, answering, current, pinned: Boolean(chosen?.pinned) }),
  );
  const notes = notesFor({ entries, chosen, router, sync, editorClaude, now });
  return [
    "<table>",
    heading({ chosen, router, sync, roles, now, windows }),
    ...body,
    "</table>",
    ...notes.map((note) => `<div>${note}</div>`),
  ].join("");
}

/** The first line: the router, roles and sync over the names, the titles over the windows, the actions at the right. */
function heading({ chosen, router, sync, roles, now, windows }) {
  const left = [
    chosen?.account === AUTO ? quiet(icon("sparkle", "Auto: each session starts on the account ranked first")) : "",
    routerControl(router),
    roles?.inUse
      ? button("organization", `Roles are in use, ${roles.mode}. Click to change the mode.`, "zclaude.rolesMode")
      : "",
    syncControl(sync, now),
  ].filter(Boolean);
  const right = [
    button("refresh", "Look up every account's usage again", "zclaude.refresh"),
    button("add", "Add an account", "zclaude.add"),
    button("browser", "Open the console", "zclaude.openConsole"),
    button("list-unordered", "Switch account, pin this folder, and everything else", "zclaude.pick"),
  ];
  return [
    `<tr><td></td><td>${left.join(GUTTER)}</td>`,
    ...windows.map(({ title }) => `<td width="${WINDOW_WIDTH}">${quiet(unbroken(title))}</td>`),
    `<td colspan="${TAIL_COLUMNS}" align="right">${right.join("&nbsp;")}</td></tr>`,
  ].join("");
}

/** The router's switch: struck through while it is off. */
function routerControl(router) {
  if (!router) return "";
  if (!router.enabled) return button("circle-slash", "The router is off. Click to turn it on.", "zclaude.routerOn");
  const mode = router.anthropic === "balanced" ? "balanced" : "sticky";
  return button("arrow-swap", `The router is on, ${mode}. Click to turn it off.`, "zclaude.routerOff");
}

/** Sync: a click syncs now, or sets it up while it is off. */
function syncControl(sync, now) {
  if (!sync) return "";
  if (!sync.enabled)
    return button(
      "cloud-upload",
      "Sync is off. Click to keep the same profiles on your other machines.",
      "zclaude.syncOn",
    );
  const when = ago(sync.lastSync, now);
  return button("cloud", `Sync is on${when ? `, last run ${when}` : ""}. Click to sync now.`, "zclaude.syncNow");
}

/**
 * The columns after the windows: the sessions' dot and count, the start button, the padlock. An icon always has a cell to itself: it is an inline block, which
 * a line may break beside whatever space follows, and "● 1" once stood on two lines.
 */
const TAIL_COLUMNS = 4;
/** A window's column in pixels, the same for each: what the widest pair, "100% 17h 21m", takes. */
const WINDOW_WIDTH = 88;

/** A row's height: the one way to put air between lines, since no padding or margin gets through. */
const ROW = ' height="34"';

/**
 * The windows drawn, in order: the two every plan can have, then each model's own week, titled
 * with the tier the daemon says that model is in ("T1 (Fable)").
 * @param {Array<{name: string, tier?: string}>} models
 * @returns {Array<{title: string, what: string, of: (usage: any) => any}>}
 */
function windowsOf(models) {
  return [
    { title: "5 hours", what: "5-hour limit", of: (usage) => usage.fiveHour },
    { title: "Week", what: "weekly limit", of: (usage) => usage.weekly },
    ...models.map(({ name, tier }) => ({
      title: tier ? `${tier} (${name})` : name,
      what: `weekly limit of its own for ${name}`,
      of: (usage) => (usage.scoped ?? []).find((scope) => scope.name === name),
    })),
  ];
}

/**
 * The rows: the default login folded into the profile that is the same account, since both
 * would show one quota. They stay two rows while only one of them is locked.
 * @param {Array<any>} entries
 * @returns {Array<{entry: any, names: string[]}>} each row's entry and every name it stands for
 */
function foldDefault(entries) {
  const fallback = defaultEntry(entries);
  const twin = entries.find(
    (entry) => entry !== fallback && Boolean(entry.locked) === Boolean(fallback?.locked) && isTwin(entry, fallback),
  );
  return entries
    .filter((entry) => !twin || entry !== fallback)
    .map((entry) => ({ entry, names: entry === twin ? [entry.name, DEFAULT_LOGIN] : [entry.name] }));
}

function isTwin(entry, other) {
  return (other?.sameAccountAs ?? []).includes(entry.name);
}

function accountRow({ entry, names }, { windows, now, busy, answering, current, pinned }) {
  const here = names.includes(current);
  const serving = names.map((name) => answering.get(name)).find(Boolean);
  return [
    `<tr${ROW}><td>${lead({ here, pinned, serving })}</td>`,
    `<td>${nameCell(entry, names, here)}</td>`,
    usageCells(entry, windows, now),
    sessionCells(busy[entry.name]),
    actionCells(entry, here, now),
    "</tr>",
  ].join("");
}

/** The marks before a name: where new sessions start, and the account answering now. */
function lead({ here, pinned, serving }) {
  const start = pinned
    ? button("pinned", "This folder is pinned here. Click to follow the machine's account.", "zclaude.unpin")
    : quiet(icon("check", "New sessions start here, in every window and terminal"));
  const others = (serving ?? []).map(shown);
  const forWhom = others.length > 0 ? ` for sessions started on ${others.join(", ")}` : "";
  const marks = [here ? start : "", serving ? quiet(icon("pulse", `Answering now${forWhom}`)) : ""];
  return marks.join("");
}

/** A name as the panel shows it: the default login is "default", as `zclaude use` has it. */
function shown(name) {
  return name === DEFAULT_LOGIN ? "default" : name;
}

/** The name, with the account behind it, its roles and its age of reading in the tooltip. */
function nameCell(entry, names, here) {
  const own = entry.usage;
  const credits = own?.credits?.enabled || own?.credits?.spendLimitReached ? creditsText(own.credits) : "";
  const about = [accountOf(entry), rolesText(entry), credits].filter(Boolean).join(" · ");
  const label = unbroken(shown(entry.name));
  const also = [...names.slice(1), ...(entry.sameAccountAs ?? []).filter((name) => name !== DEFAULT_LOGIN)];
  const twin = also.length > 0 ? `<br>${quiet(`=&nbsp;${unbroken(also.map(shown).join(", "))}`)}` : "";
  return `<span${tip(about)}>${here ? `<b>${label}</b>` : label}</span>${twin}${GUTTER}`;
}

/** Every window of one account, or the one thing to say when it has none to show. */
function usageCells(entry, windows, now) {
  const all = (html) => `<td colspan="${windows.length}">${html}</td>`;
  if (entry.primary === false) return all(quiet("your own server, no limits"));
  const own = entry.usage;
  const need = signInNeed(entry);
  if (need) return all(signIn(entry, need));
  if (own && Object.hasOwn(STATES, own.state)) return all(quiet(escapeHtml(STATES[own.state] || "no usage yet")));
  if (!own) return all("");
  return windows.map(({ what, of }) => windowCell(of(own), what, now)).join("");
}

/**
 * In place of the numbers, which a login that no longer works would only make look healthy: what is
 * wrong, and a link that names the account to sign in as. The default login belongs to Claude Code.
 */
function signIn(entry, { what, as }) {
  // One that never had an account is a job left for later, not a fault.
  const said = as ? alarm(`${icon("error")}&nbsp;<b>${unbroken(what)}</b>`) : quiet(unbroken(what));
  const how = as ? `sign in as ${as}` : "sign in";
  if (entry.name === DEFAULT_LOGIN) return `${said}<br>${quiet(`${escapeHtml(how)}, with /login in Claude Code`)}`;
  const title = `Opens a terminal running zclaude account login ${entry.name}`;
  return `${said}<br>${link(`${icon("key")}&nbsp;${unbroken(how)}`, title, "zclaude.signIn", entry.name)}`;
}

/** One window: the number and when it resets (no time while nothing of it is running), over its bar. */
function windowCell(window, what, now) {
  if (!window) return `<td><span title="No ${escapeHtml(what)}">${quiet("–")}</span></td>`;
  const left = countdown(window.resetsAt, now);
  const why = left ? `Resets ${localTime(window.resetsAt, now)}` : "Not running: it opens with the next request";
  return `<td><span${tip(why)}>${Math.round(window.pct)}%&nbsp;${quiet(unbroken(left))}</span><br>${bar(window.pct)}</td>`;
}

/** Where a window stops being comfortable, and where it stops being fine. */
const WARN = 60;
const CRITICAL = 85;
/** Literals rather than theme colours, which the sanitiser of an older editor drops from a background. */
const COLOURS = { calm: "#3fb950", warn: "#d29922", critical: "#f85149", track: "#6e768166" };
/** What a bar is filled with: narrow no-break spaces, which are thin, keep their width and never wrap. */
const CELL = "\u{202F}";
/** A bar's cells: as many as fill a window's column. */
const CELLS = 63;

function bar(pct) {
  const share = Math.min(100, Math.max(0, pct));
  // Anything spent shows a cell, and only a full window fills the bar.
  const filled =
    share === 0 ? 0 : Math.min(share < 100 ? CELLS - 1 : CELLS, Math.max(1, Math.round((share / 100) * CELLS)));
  const colour = share >= CRITICAL ? COLOURS.critical : share >= WARN ? COLOURS.warn : COLOURS.calm;
  const part = (count, fill) =>
    count > 0 ? `<span style="background-color:${fill};">${CELL.repeat(count)}</span>` : "";
  // Three sizes down: a slim bar reads as a gauge, a full-height one as a block.
  return `<small><small><small>${part(filled, colour)}${part(CELLS - filled, COLOURS.track)}</small></small></small>`;
}

/** How many sessions run on an account: a filled dot while one works, a hollow one while all wait. */
function sessionCells(counts) {
  if (!counts?.total) return "<td></td><td></td>";
  const words = `${counts.total} session${counts.total === 1 ? "" : "s"} open, ${counts.working} working`;
  const dot = quiet(icon(counts.working > 0 ? "circle-filled" : "circle-outline", words));
  return `<td>${dot}</td><td><span${tip(words)}>${quiet(String(counts.total))}</span>&nbsp;</td>`;
}

/** What a row offers: start sessions here, and the padlock. A server of your own takes neither. */
function actionCells(entry, here, now) {
  if (entry.primary === false) return "<td></td><td></td>";
  const start =
    here || signInNeed(entry)
      ? ""
      : button("play", `Start new sessions on ${shown(entry.name)}`, "zclaude.use", entry.name);
  return `<td>${start}</td><td align="right">&nbsp;${padlock(entry, now)}</td>`;
}

/** Open: a click locks the account. Closed: what locked it, and a click lifts it when the person set it. */
function padlock(entry, now) {
  const { name, locked } = entry;
  if (!locked) return button("unlock", `Lock ${shown(name)}, so no new work goes to it`, "zclaude.lock", name);
  if (!isManual(locked)) return quiet(icon("lock", lockText(locked, now)));
  return button("lock", `${lockText(locked, now)} Click to unlock.`, "zclaude.unlock", name);
}

/** The sentences: only what is wrong or has changed, each with the way out where there is one. */
function notesFor({ entries, chosen, router, sync, editorClaude, now }) {
  const unreachable = (router?.enabled ? (router.alternates ?? []) : [])
    .filter((one) => one.up === false)
    .map((one) => `${escapeHtml(one.name)} is not answering.`);
  const warnings = [
    editorClaude
      ? ""
      : `Claude Code's extension is not installed in this editor. ${link("Install", "Find it in the marketplace", "workbench.extensions.search", CLAUDE_CODE_EXTENSION)}`,
    chosen && !chosen.followed
      ? `Only <code>zclaude</code> launches follow this choice. ${link("Install the shims", "So plain claude and this editor follow it too", "zclaude.install")}`
      : "",
    ...unreachable,
    sync?.enabled && sync.lastError ? `The last sync failed: ${escapeHtml(sync.lastError)}` : "",
  ];
  const changed = defaultLoginChange(entries, now);
  return [
    ...warnings.filter(Boolean).map((text) => `${icon("warning")}&nbsp;${text}`),
    ...(changed ? [`${icon("info")}&nbsp;${changed}`] : []),
  ];
}

/** That the default login was re-signed outside zclaude, or null. */
function defaultLoginChange(entries, now) {
  const changed = defaultEntry(entries);
  if (!changed?.previous) return null;
  const when = changed.since ? ` at ${escapeHtml(localTime(Date.parse(changed.since), now))}` : "";
  return `Your default login is now ${escapeHtml(accountOf(changed))} (signed in outside zclaude${when}; it was ${escapeHtml(changed.previous)}).`;
}

/**
 * The status bar: the account a session here starts on, marked when it comes from this
 * folder's pin. The name comes first because a status bar is a row of other people's icons.
 * When the router has moved this account's sessions, the account answering them follows an arrow.
 * @param {View & {problem?: string | null}} [args]
 */
function statusBarText({ entries = [], chosen = null, problem = null, router = null } = {}) {
  if (problem) return problem === PROBLEMS.noClaude ? "zc $(circle-slash)" : "zc $(warning)";
  if (entries.length === 0) return "zc $(warning)";
  const account = chosen?.account ?? DEFAULT_LOGIN;
  const fallback = defaultEntry(entries);
  const label = account === DEFAULT_LOGIN ? (shortLabel(fallback) ?? "default") : account;
  const needs = signInAlarms(entries, account);
  // The one this window starts on is said in words; the others by name, after it.
  const mine = needs.find((entry) => entry.name === account);
  if (mine) return `zc $(error) ${label}: ${signInNeed(mine).what.toLowerCase()}`;
  const marks = [chosen?.pinned ? "$(pinned)" : "", label, movedTo(router, account)];
  const others = needs.map((entry) => `$(error) ${entry.name}`);
  return ["zc", ...marks, chosen?.followed === false ? "$(warning)" : "", ...others].filter(Boolean).join(" ");
}

/** The account answering now, when the router has moved this one's sessions to it. */
function movedTo(router, account) {
  const served = servedOn(router).get(account);
  return served && served !== account ? `$(arrow-right) ${served}` : "";
}

module.exports = { OUTDATED, PROBLEMS, hoverPanel, statusBarText };
