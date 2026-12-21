// The hover: what a glance needs, in order. Where new sessions start and the one thing
// to do about it; the router, the live order and sync; every account's windows;
// the notes; the footer actions. And the words for when the daemon cannot give the
// accounts at all.
//
// This is the popup, and it is a hover because that is the only anchored surface an
// extension has. There is no API to open a hover on click, so the rich view lives here
// and the click opens the menu (menu.js).
//
// Pure: no VS Code, no child processes.

"use strict";

const {
  AUTO,
  CLAUDE_CODE_EXTENSION,
  DEFAULT_LOGIN,
  NEEDS_SIGN_IN,
  STATES,
  accountOf,
  defaultEntry,
  inUseBy,
  organisationOf,
  profilesOf,
  servedOn,
  sharedAccountLines,
  shortLabel,
  usageByName,
} = require("./accounts.js");
const { GUTTER, anchor, escapeHtml, icon, link, twoLines } = require("./html.js");
const { ago, clock, columnTitle, creditsText, localTime, windowCell, windowNames, windowOf } = require("./usage.js");
const { isManual, lockText } = require("./lock.js");
const { rolesLine, rolesText } = require("./roles.js");

/**
 * What keeps the bar from showing an account: null (nothing does), "down" (no
 * daemon answering), "update" (the zclaude running has no daemon API) or
 * "failed" (the daemon refused or could not give the accounts).
 */
const PROBLEMS = Object.freeze({ down: "down", update: "update", failed: "failed" });

/** What to say about a zclaude with no daemon API, which the extension reads everything through. */
function outdatedText() {
  return "The zclaude on this machine has no daemon API, which is what this build of the extension reads.";
}

/** The classes of work, in the order `zclaude router status` lists them. */
const CLASSES = Object.freeze(["fable", "opus", "sonnet", "haiku"]);

/**
 * The live order, one line per distinct order: which account each class of work
 * goes to next (the first account, in bold), then the ones after it, and for an
 * account with a deadline (the latest moment its perishable room must start being
 * spent) when that is. From the daemon's ranking (`GET state`'s `ranking`), which
 * it announces on `api/events` whenever it changes. Nothing when the daemon gave
 * no ranking.
 * @param {{classes?: Record<string, Array<{name: string, deadline: number | null}>>} | null} ranking
 * @param {number} now
 * @returns {string[]}
 */
function orderLines(ranking, now = Date.now()) {
  if (!ranking?.classes || typeof ranking.classes !== "object") return [];
  const groups = new Map();
  for (const klass of CLASSES) {
    const accounts = (Array.isArray(ranking.classes[klass]) ? ranking.classes[klass] : []).filter((row) => row?.name);
    if (accounts.length === 0) continue;
    const key = JSON.stringify(accounts);
    if (!groups.has(key)) groups.set(key, { classes: [], accounts });
    groups.get(key).classes.push(klass);
  }
  const lead = (at) => `$(list-ordered) ${at === 0 ? "**Order** " : ""}`;
  if (groups.size === 0) return [`${lead(0)}no account has room`];
  return [...groups.values()].map(({ classes, accounts }, at) => {
    const order = accounts
      .map((row, index) => {
        const name = escapeHtml(row.name);
        const by = row.deadline ? ` (spend by ${clock(row.deadline, now)})` : "";
        return index === 0 ? `**${name}**${by}` : `${name}${by}`;
      })
      .join(" then ");
    return `${lead(at)}${classes.join(", ")} → ${order}`;
  });
}

/** The hover when no daemon answers: what starts one, and that this item comes back by itself. */
function daemonDownPanel(detail = null) {
  return [
    "**zclaude** daemon is not answering.",
    detail ? escapeHtml(detail) : null,
    "",
    "Start it with `zclaude setup services`, or run `zclaude router serve` in a terminal.",
    "",
    "This item comes back on its own once it does.",
  ]
    .filter((line) => line !== null)
    .join("\n");
}

/** The hover when the daemon answered something other than the accounts. */
function failedPanel(detail = null) {
  return [
    "#### $(warning) zclaude could not read your accounts",
    "",
    escapeHtml(detail),
    "",
    "See the zclaude output channel.",
  ]
    .filter((line) => line !== "")
    .join("\n");
}

/** The hover when this zclaude has no daemon API: update it. */
function noApiPanel() {
  return [
    "#### $(warning) zclaude needs an update",
    "",
    outdatedText(),
    "",
    link("$(cloud-download) Update", "zclaude.pick"),
  ].join("\n");
}

/** The hover for a problem that keeps the accounts off the bar; null when there is none. */
function problemPanel(problem, detail = null) {
  if (problem === PROBLEMS.down) return daemonDownPanel(detail);
  if (problem === PROBLEMS.update) return noApiPanel();
  if (problem === PROBLEMS.failed) return failedPanel(detail);
  return null;
}

/**
 * The hover panel, in the order a glance needs it: where new sessions start
 * and the one thing to do about it; the router, the live order and sync, each
 * with its next step; every account's windows; then the notes and the footer
 * actions.
 *
 * This is the popup, and it is a hover because that is the only anchored
 * surface an extension has. There is no API to open a hover on click, so the
 * rich view lives here and the click opens the menu.
 *
 * @param {{entries?: Array<object>, chosen?: {account: string, pinned: boolean, followed: boolean} | null, busy?: Record<string, object>, problem?: "down" | "update" | "failed" | null, detail?: string | null, now?: number, ranking?: object | null, router?: object | null, sync?: object | null, roles?: object | null, editorClaude?: boolean}} args
 */
function hoverPanel({
  entries = [],
  chosen = null,
  busy = {},
  problem = null,
  detail = null,
  now = Date.now(),
  ranking = null,
  router = null,
  sync = null,
  roles = null,
  editorClaude = true,
}) {
  const trouble = problemPanel(problem, detail);
  if (trouble) return trouble;
  const usage = usageByName(entries);
  const current = chosen?.account ?? DEFAULT_LOGIN;
  const missing = editorClaude
    ? null
    : `$(warning) Claude Code's extension is not installed in this editor. ${link("Install", "workbench.extensions.search", CLAUDE_CODE_EXTENSION)}`;
  const table =
    entries.length > 0 ? accountTable({ entries, usage, busy, current, pinned: chosen?.pinned, now, router }) : null;
  const footer = [
    link("$(refresh) Refresh", "zclaude.refresh"),
    link("$(add) Add account", "zclaude.add"),
    link("$(browser) Console", "zclaude.openConsole"),
    link("$(list-unordered) Menu", "zclaude.pick"),
  ].join("&nbsp;&nbsp;·&nbsp;&nbsp;");
  const blocks = [
    headline({ entries, chosen }).join("\n"),
    missing,
    routerLine(router),
    rolesBlock(roles),
    ...orderLines(ranking, now),
    syncLine(sync, now),
    table,
    ...notes({ entries, now }),
    "---",
    footer,
  ];
  return blocks.filter(Boolean).join("\n\n");
}

/** The roles line with its two actions, or nothing while no profile has a role. */
function rolesBlock(roles) {
  const line = rolesLine(roles);
  if (!line) return null;
  return `${line}&nbsp;&nbsp;${link("Set roles", "zclaude.setRoles")} · ${link("Change mode", "zclaude.rolesMode")}`;
}

/** What changes the reading of the numbers: a default login signed in elsewhere, a profile on the wrong account, two names for one account. */
function notes({ entries, now }) {
  return [
    defaultLoginChange(entries, now),
    ...lockLines(entries, now),
    ...sharedAccountLines(profilesOf(entries)).map(escapeHtml),
  ].filter(Boolean);
}

/** One line per locked account, with what the lock says. */
function lockLines(entries, now) {
  return entries
    .filter((entry) => entry.locked)
    .map((entry) => `$(lock) **${escapeHtml(entry.name)}** ${escapeHtml(lockText(entry.locked, now))}`);
}

/**
 * The top of the hover: the account new sessions start on, as a heading, and
 * the one action that changes it.
 * @returns {string[]}
 */
function headline({ entries, chosen }) {
  const account = chosen?.account ?? DEFAULT_LOGIN;
  const fallback = defaultEntry(entries);
  let title = `$(account) ${escapeHtml(account)}`;
  let what = "new sessions start here, in every window and terminal";
  if (account === DEFAULT_LOGIN) {
    title = "$(account) Default login";
    if (fallback && fallback.signedIn !== false) what = `${escapeHtml(accountOf(fallback))} · ${what}`;
  } else if (account === AUTO) {
    title = "$(sparkle) Auto";
    what = "each new session starts on the account the router ranks first";
  }
  if (chosen?.pinned) what = `$(pinned) this folder is pinned here · ${link("Unpin", "zclaude.unpin")}`;
  const unfollowed =
    chosen && !chosen.followed
      ? ["", `$(warning) Only \`zclaude\` launches follow this. ${link("Install the shims", "zclaude.install")}`]
      : [];
  return [`#### ${title}`, "", `${what}&nbsp;&nbsp;${link("$(arrow-swap) Switch", "zclaude.pick")}`, ...unfollowed];
}

/** The table itself, as HTML, because a hover renders one and nothing else does. */
function accountTable({ entries, usage, busy, current, pinned, now, router = null }) {
  const names = windowNames(entries, usage);
  const head = ["", ...names.map(columnTitle), "", "", ""]
    .map((name) => `<th>${escapeHtml(name)}${GUTTER}</th>`)
    .join("");
  const routing = { inUse: inUseBy(router), movedTo: servedOn(router).get(current) ?? null };
  const rows = entries.map((entry) => profileRow({ entry, usage, busy, current, pinned, names, now, routing }));
  return `<table><tr>${head}</tr>${rows.join("")}</table>`;
}

function profileRow({ entry, usage, busy, current, pinned, names, now, routing }) {
  const own = usage[entry.name];
  const stopped = own && Object.hasOwn(STATES, own.state) ? STATES[own.state] || "no usage" : "";
  // A server of your own has no plan, so no windows to draw.
  const local = entry.primary === false;
  let cells = names.map((name) => windowCell(windowOf(own, name), now)).join("");
  if (local) cells = `<td colspan="${names.length}">${icon("server")}&nbsp;no limits<br><small>&nbsp;</small></td>`;
  else if (stopped) cells = `<td colspan="${names.length}">${escapeHtml(stopped)}<br><small>&nbsp;</small></td>`;
  const isDefault = entry.name === DEFAULT_LOGIN;
  const here = entry.name === current;
  const tick = here ? `${icon("check")}&nbsp;` : "";
  const title = isDefault ? "default" : escapeHtml(entry.name);
  // Extra-usage credits matter only on an account that has them switched on;
  // "spent" on one that never had them says nothing about the plan.
  const credit = own?.credits?.enabled || own?.credits?.spendLimitReached ? creditsText(own.credits) : "";
  return [
    "<tr>",
    twoLines(
      `${tick}<b>${title}</b>`,
      escapeHtml([credit || organisationOf(entry), rolesText(entry)].filter(Boolean).join(" · ")),
    ),
    cells,
    twoLines(sessionsCell(busy[entry.name]), ""),
    actionCell({ entry, here, pinned, usage: own, routing }),
    lockCell(entry),
    "</tr>",
  ].join("");
}

/** How many sessions run on an account: a filled dot while one works, a hollow one while all wait. */
function sessionsCell(counts) {
  if (!counts?.total) return "";
  return `${icon(counts.working > 0 ? "circle-filled" : "circle-outline")}&nbsp;${counts.total}`;
}

/**
 * The lock column: a padlock on a locked account, with the way to lift a lock the
 * person set; a link to lock one that is not. A server of your own has no account to lock.
 */
function lockCell(entry) {
  if (entry.primary === false) return twoLines("", "");
  if (!entry.locked) return twoLines("", anchor("Lock", "zclaude.lock", entry.name));
  const lift = isManual(entry.locked) ? anchor("Unlock", "zclaude.unlock", entry.name) : "";
  return twoLines(icon("lock"), lift);
}

/** What the last column offers for one row. */
function actionCell({ entry, here, pinned, usage, routing = { inUse: new Map(), movedTo: null } }) {
  // A local model server answers subagent work through the router; it is never
  // an account a session runs on, so it is offered no use or pin.
  if (entry.primary === false) return twoLines("helper", "");
  const isDefault = entry.name === DEFAULT_LOGIN;
  const needsSignIn = NEEDS_SIGN_IN.has(usage?.state) || (isDefault && entry.signedIn === false);
  // A broken login is offered a way out ahead of anything else. The default
  // login belongs to Claude Code, which asks for its own sign-in.
  if (needsSignIn) {
    return twoLines(isDefault ? "sign in to Claude Code" : anchor("Sign in", "zclaude.signIn", entry.name), "");
  }
  // "In use" follows the router: the account answering now, which is not the
  // starting account once that one is full (sticky) or always (balanced).
  const standingFor = routing.inUse.get(entry.name);
  if (standingFor) {
    const forWhom = standingFor.length > 0 ? `for ${standingFor.map((name) => escapeHtml(name)).join(", ")}` : "";
    return twoLines(`${icon("pulse")}&nbsp;answering`, forWhom);
  }
  if (here && routing.movedTo && routing.movedTo !== entry.name)
    return twoLines(pinned ? icon("pinned") : "", `${icon("arrow-right")}&nbsp;${escapeHtml(routing.movedTo)}`);
  if (here) return twoLines(pinned ? icon("pinned") : "", "");
  return twoLines(anchor("Use", "zclaude.use", entry.name), "");
}

/**
 * The status bar: the account a session here starts on, marked when it comes
 * from this folder's pin. The name comes first because a status bar is a row
 * of other people's icons, and a bare address identifies nothing. When the
 * router has moved this account's sessions elsewhere, the account answering
 * them follows an arrow.
 * @param {{entries?: Array<object>, chosen?: {account: string, pinned: boolean, followed: boolean} | null, problem?: "down" | "update" | "failed" | null, router?: object | null}} [args]
 */
function statusBarText({ entries = [], chosen = null, problem = null, router = null } = {}) {
  if (problem) return "zc $(warning)";
  const account = chosen?.account ?? DEFAULT_LOGIN;
  const fallback = defaultEntry(entries);
  if (account === DEFAULT_LOGIN && fallback?.signedIn === false) return "zc $(circle-slash)";
  const label = account === DEFAULT_LOGIN ? (fallback ? (shortLabel(fallback) ?? "default") : null) : account;
  const pin = chosen?.pinned ? "$(pinned)" : null;
  const unfollowed = chosen?.followed === false ? "$(warning)" : null;
  const moved = movedText(router, account);
  return ["zc", pin, label, moved, unfollowed].filter(Boolean).join(" ");
}

/** The account answering now, when the router has moved this one's sessions, for the status bar. */
function movedText(router, account) {
  const served = servedOn(router).get(account);
  return served && served !== account ? `$(arrow-right) ${served}` : null;
}

/** The line saying the default login was re-signed outside zclaude, or null. */
function defaultLoginChange(entries, now) {
  const changed = defaultEntry(entries);
  if (!changed?.previous) return null;
  const when = changed.since ? ` at ${escapeHtml(localTime(Date.parse(changed.since), now))}` : "";
  return `$(info) Your default login is now ${escapeHtml(accountOf(changed))} (signed in outside zclaude${when}; it was ${escapeHtml(changed.previous)}).`;
}

/**
 * One line on the router, from `zclaude router status --json`: whether it is
 * on, in which mode, where sonnet- and haiku-class work goes first, and which
 * alternate answered each class lately.
 * @param {{enabled?: boolean, anthropic?: string, alternates?: Array<{name: string, up?: boolean | null}>, serving?: {models?: Array<{klass: string, via: string}>}} | null} router
 */
function routerLine(router) {
  if (!router) return null;
  if (!router.enabled) return `$(arrow-swap) **Router** off&nbsp;&nbsp;${link("Turn on", "zclaude.routerOn")}`;
  const mode = router.anthropic === "balanced" ? "balanced" : "sticky";
  const alternates = (router.alternates ?? []).map((one) =>
    one.up === false ? `$(warning) ${escapeHtml(one.name)} unreachable` : escapeHtml(one.name),
  );
  const helpers = alternates.length > 0 ? ` · helpers ${alternates.join(", ")}` : "";
  return `$(arrow-swap) **Router** on · ${mode}${helpers}&nbsp;&nbsp;${link("Turn off", "zclaude.routerOff")}`;
}

/**
 * One line on sync, from \`zclaude sync status --json\`: off with the way to turn
 * it on, or on as whom and when it last synced, with its actions. Null from a
 * zclaude that has no sync.
 * @param {{enabled?: boolean, email?: string | null, lastSync?: string | null, lastError?: string | null} | null} sync
 */
function syncLine(sync, now = Date.now()) {
  if (!sync) return null;
  if (!sync.enabled) return `$(cloud) **Sync** off&nbsp;&nbsp;${link("Set up with Google", "zclaude.syncOn")}`;
  const when = sync.lastSync ? ` · synced ${ago(sync.lastSync, now)}` : "";
  const line = `$(cloud) **Sync** on${when}&nbsp;&nbsp;${link("Sync now", "zclaude.syncNow")} · ${link("Stop", "zclaude.syncOff")}`;
  return sync.lastError ? `${line}\n\n$(warning) The last sync failed: ${escapeHtml(sync.lastError)}` : line;
}

module.exports = { PROBLEMS, orderLines, hoverPanel, outdatedText, statusBarText };
