// Turning zclaude's JSON into what the status bar, its hover and the list show.
//
// Pure: no VS Code, no child processes. The extension is mostly this plus
// plumbing, so this is where the tests are.
//
// One constraint shapes all of it. The list and the status bar are drawn in the
// editor's UI font, which is proportional and offers no styling hook, so
// nothing there can be lined up or drawn as a gauge: blocks are proportional
// too, and rules render as one unbroken line whatever their value. Inside a
// fenced block in the hover the font is fixed. So the numbers go in the hover
// and the list carries names and who they are.

"use strict";

/**
 * What keeps the bar from showing an account: null (nothing does), "down" (no
 * daemon answering), "update" (the zclaude running has no daemon API) or
 * "failed" (the daemon refused or could not give the accounts).
 */
const PROBLEMS = Object.freeze({ down: "down", update: "update", failed: "failed" });

/** The name `zclaude account list` gives the login plain `claude` uses. */
const DEFAULT_LOGIN = "claude";

/** The account that is whichever profile the router ranks first when a session starts. */
const AUTO = "auto";

/**
 * The variable zclaude 0.3 wrote into `claudeCode.environmentVariables` to pin
 * a workspace. Read only to move such a pin to `zclaude pin` and remove it.
 */
const CONFIG_DIR_VAR = "CLAUDE_CONFIG_DIR";

const ACTIONS = Object.freeze({
  use: "zclaude.action.use",
  routerSticky: "zclaude.action.routerSticky",
  routerBalanced: "zclaude.action.routerBalanced",
  routerOff: "zclaude.action.routerOff",
  off: "zclaude.action.off",
  syncOn: "zclaude.action.syncOn",
  syncNow: "zclaude.action.syncNow",
  syncLogin: "zclaude.action.syncLogin",
  pin: "zclaude.action.pin",
  unpin: "zclaude.action.unpin",
  refresh: "zclaude.action.refresh",
  add: "zclaude.action.add",
  remove: "zclaude.action.remove",
});

/** What to say about a zclaude with no daemon API, which the extension reads everything through. */
function outdatedText() {
  return "The zclaude on this machine has no daemon API, which is what this build of the extension reads.";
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
 * The account line for a profile, as `zclaude account list --json` gives it.
 * A Z.ai profile has no Anthropic login, so zclaude reports it as signed out;
 * saying that here would be wrong, since its key is somewhere else entirely.
 */
function accountOf(profile) {
  if (profile.provider === "zai") return "Z.ai coding plan";
  if (profile.account) return profile.account;
  if (profile.identity?.email) return profile.identity.email;
  return "signed out";
}

const STATES = {
  unauthorized: "sign in to see usage",
  dead: "login expired",
  throttled: "usage rate limited",
  offline: "usage unavailable",
  unknown: "",
};

/** The two states a sign-in fixes, and nothing else does. Mirrors `signInHint`. */
const NEEDS_SIGN_IN = new Set(["unauthorized", "dead"]);

/** A directory compared without a trailing slash, which settings often carry. */
function normaliseDir(dir) {
  const text = String(dir ?? "").trim();
  let end = text.length;
  while (end > 1 && (text[end - 1] === "/" || text[end - 1] === "\\")) end -= 1;
  return text.slice(0, end);
}

/**
 * The CLAUDE_CONFIG_DIR a `claudeCode.environmentVariables` array sets, or null.
 * @param {unknown} variables
 */
function configDirOf(variables) {
  if (!Array.isArray(variables)) return null;
  const entry = variables.find((one) => one?.name === CONFIG_DIR_VAR);
  return typeof entry?.value === "string" && entry.value.trim() ? entry.value : null;
}

/** The array without CLAUDE_CONFIG_DIR, or null when nothing is left and the setting should go. */
function withoutConfigDir(variables) {
  const others = (Array.isArray(variables) ? variables : []).filter((one) => one?.name !== CONFIG_DIR_VAR);
  return others.length > 0 ? others : null;
}

/** The profile whose config directory is `dir`, or null for one zclaude does not know. */
function profileForDir(dir, entries) {
  if (!dir) return null;
  const wanted = normaliseDir(dir);
  const match = entries.find((entry) => entry.name !== DEFAULT_LOGIN && normaliseDir(entry.dir) === wanted);
  return match?.name ?? null;
}

/** The deepest pinned folder containing `folder`, as `zclaude exec` resolves it. */
function pinFor(folder, pins) {
  if (!folder) return null;
  const here = normaliseDir(folder);
  let best = null;
  const entries = Object.entries(pins ?? {});
  for (const [dir, account] of entries) {
    const root = normaliseDir(dir);
    const inside = here === root || here.startsWith(root.endsWith("/") ? root : `${root}/`);
    if (inside && (!best || root.length > best.dir.length)) best = { dir: root, account };
  }
  return best;
}

/**
 * The account a Claude Code session started in `folder` gets: the folder's pin,
 * else the machine's active account. `accounts` is `zclaude use --json`.
 * @returns {{account: string, pinned: boolean, followed: boolean}}
 */
function selection(accounts, folder) {
  const pin = pinFor(folder, accounts?.pins);
  const account = pin?.account ?? accounts?.active ?? DEFAULT_LOGIN;
  return { account, pinned: Boolean(pin), followed: Boolean(accounts?.shims?.installed) };
}

/**
 * Running sessions per row, from `zclaude sessions --json`. Counted by the
 * account a row holds now (its `accountKey`), so a default login re-signed to
 * another account does not inherit the sessions of the one it held before,
 * and two rows on one account show one load. A zclaude without account keys
 * is counted by profile name, as it was.
 * @param {Array<{name: string, accountKey?: string | null}>} entries
 * @param {{byAccount?: [string, object][], byProfile?: [string, object][]} | null | undefined} sessions
 * @returns {Record<string, object>}
 */
function busyByName(entries, sessions) {
  const byAccount = new Map(Array.isArray(sessions?.byAccount) ? sessions.byAccount : []);
  const byProfile = new Map(Array.isArray(sessions?.byProfile) ? sessions.byProfile : []);
  const out = {};
  for (const entry of entries) {
    const counts = entry.accountKey && byAccount.size > 0 ? byAccount.get(entry.accountKey) : byProfile.get(entry.name);
    if (counts) out[entry.name] = counts;
  }
  return out;
}

/** The readings `GET usage` gives, `{name: usage}`, put on each entry that has none of its own. */
function withUsage(entries, readings) {
  if (typeof readings !== "object" || !readings) return entries;
  return entries.map((entry) => {
    const reading = readings[entry.name];
    return reading === undefined || entry.usage ? entry : { ...entry, usage: reading };
  });
}

/** `{name: usage}` from the entries, which carry usage once `withUsage` has run. */
function usageByName(entries) {
  return Object.fromEntries(entries.filter((entry) => entry.usage).map((entry) => [entry.name, entry.usage]));
}

/** The default login's entry, which `list --json` puts first. */
function defaultEntry(entries) {
  return entries.find((entry) => entry.name === DEFAULT_LOGIN) ?? null;
}

/** The registered profiles: every entry but the default login. */
function profilesOf(entries) {
  return entries.filter((entry) => entry.name !== DEFAULT_LOGIN);
}

/** "vipinr" for vipinr@x.com, as short as a status bar item can afford. */
function shortLabel(entry) {
  const email = entry?.identity?.email;
  if (email) return email.split("@", 1)[0];
  return null;
}

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * How long until a window resets: "2h 8m", "45m", "6d 4h". This mirrors
 * src/usage/when.js rather than importing it: the extension is a separate
 * CommonJS bundle with no build step, so it cannot reach into the CLI's ESM.
 * @param {number | null} at epoch milliseconds, as zclaude's JSON carries it
 */
function countdown(at, now = Date.now()) {
  if (typeof at !== "number" || !Number.isFinite(at)) return "";
  const left = at - now;
  if (left < 0) return "";
  if (left < MINUTE) return "now";
  if (left < HOUR) {
    const minutes = Math.round(left / MINUTE);
    // 59m30s rounds to 60 minutes, which is an hour and should say so.
    return minutes === 60 ? "1h" : `${minutes}m`;
  }
  if (left < DAY) {
    const hours = Math.floor(left / HOUR);
    const minutes = Math.round((left % HOUR) / MINUTE);
    return minutes === 0 || minutes === 60 ? `${hours + (minutes === 60 ? 1 : 0)}h` : `${hours}h ${minutes}m`;
  }
  const days = Math.floor(left / DAY);
  const hours = Math.round((left % DAY) / HOUR);
  return hours === 0 || hours === 24 ? `${days + (hours === 24 ? 1 : 0)}d` : `${days}d ${hours}h`;
}

/** The reset as a local wall-clock time, in this machine's zone and locale. */
function localTime(at, now = Date.now()) {
  if (typeof at !== "number" || !Number.isFinite(at)) return "";
  const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(at);
  const day = new Intl.DateTimeFormat("en-CA", { dateStyle: "short" });
  if (day.format(at) === day.format(now)) return time;
  const date = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short" }).format(at);
  return `${date}, ${time}`;
}

/**
 * Whether this account already has something running. Mirrors busyMarker in
 * src/sessions/index.js, using the counts zclaude sends in its JSON.
 */
function busyText(counts) {
  if (!counts || !counts.total) return "";
  if (counts.working > 0)
    return counts.total > 1 ? `$(circle-filled) ${counts.total} running` : "$(circle-filled) running";
  if (counts.unknown > 0) return counts.total > 1 ? `$(circle-outline) ${counts.total} open` : "$(circle-outline) open";
  return counts.total > 1 ? `$(circle-outline) ${counts.total} idle` : "$(circle-outline) idle";
}

/** What is left to spend beyond the plan, when the account has that switched on. */
function creditsText(credits) {
  if (!credits) return "";
  if (credits.enabled) {
    if (credits.remaining === null || credits.remaining === undefined) return "credits on";
    const amount = credits.remaining.toFixed(2);
    return `credits ${credits.currency === "USD" ? `$${amount}` : `${amount} ${credits.currency ?? ""}`.trim()} left`;
  }
  if (credits.spendLimitReached) return "credit limit reached";
  return credits.reason === "out_of_credits" ? "credits spent" : "";
}

/**
 * A window in the list: the number, and nothing else.
 *
 * The list gives each row one short line in a proportional font. Anything more
 * there either says nothing, like a gauge that cannot render, or runs off the
 * end and is clipped, like a clock after every window. Both belong in the
 * hover, which is wide, fixed-width and can hold them.
 */
function windowText(label, window) {
  return window ? `${label} ${Math.round(window.pct)}%` : null;
}

/** "5h 12% · wk 61% · Fable 91%", or why there are no numbers. */
function usageText(usage) {
  if (!usage) return "";
  if (Object.hasOwn(STATES, usage.state)) return STATES[usage.state];
  const parts = [
    windowText("5h", usage.fiveHour),
    windowText("wk", usage.weekly),
    ...(usage.scoped ?? []).map((scope) => windowText(scope.name, scope)),
  ].filter(Boolean);
  if (parts.length === 0) return "";
  return usage.state === "stale" ? `${parts.join(" · ")} (cached)` : parts.join(" · ");
}

/** Where a window stops being comfortable, and where it stops being fine. */
const WARN = 60;
const CRITICAL = 85;

/**
 * The colours a bar is drawn in.
 *
 * Fixed hexes rather than theme variables: the sanitiser that runs over a
 * hover's HTML only lets `background-color` through when it is a literal, so
 * `var(--vscode-charts-green)` is dropped and the bar disappears. These are the
 * chart colours from the default dark and light themes, which read on both.
 */
const COLOURS = { calm: "#3fb950", warn: "#d29922", critical: "#f85149", track: "#6e768166" };

function severity(pct) {
  if (pct >= CRITICAL) return "critical";
  if (pct >= WARN) return "warn";
  return "calm";
}

/** Every window a column is needed for, in the order they first appear. */
/** A column's heading: short, since the hover gives a column little width. */
function columnTitle(name) {
  if (name === "5 hours") return "5h";
  if (name === "week") return "Week";
  return name;
}

function windowNames(profiles, usage) {
  const models = [];
  for (const profile of profiles) {
    const scopes = usage[profile.name]?.scoped ?? [];
    for (const scope of scopes) {
      if (!models.includes(scope.name)) models.push(scope.name);
    }
  }
  return ["5 hours", "week", ...models];
}

function windowOf(own, name) {
  if (name === "5 hours") return own?.fiveHour ?? null;
  if (name === "week") return own?.weekly ?? null;
  return (own?.scoped ?? []).find((scope) => scope.name === name) ?? null;
}

/** Anything that reaches the hover's HTML is somebody else's text. */
function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

const CELLS = 5;

/**
 * A bar, drawn as two coloured spans.
 *
 * VS Code's hover renders a safe subset of HTML: `span` may carry a
 * `background-color`, and the only way to give it width is to fill it with
 * something. Figure spaces are that something: fixed width, and invisible
 * against the colour behind them.
 */
function bar(pct) {
  const clamped = Math.min(100, Math.max(0, pct));
  // Anything spent at all shows a cell: an empty bar beside "5%" reads as a
  // rounding bug rather than as a nearly-untouched window.
  const filled = clamped === 0 ? 0 : Math.max(1, Math.round((clamped / 100) * CELLS));
  const block = (count, colour) => {
    if (count === 0) return "";
    const fill = "\u{2007}".repeat(count);
    return `<span style="background-color:${colour};">${fill}</span>`;
  };
  return `${block(filled, COLOURS[severity(pct)])}${block(CELLS - filled, COLOURS.track)}`;
}

/**
 * A gutter, since a hover's table cells sit flush against each other and the
 * sanitiser allows no padding: `style` is only honoured on a span, and only for
 * colour, display and border-radius.
 */
const GUTTER = "&nbsp;&nbsp;";

/**
 * Two lines, and exactly two, in every cell of the table.
 *
 * A hover's cell cannot be told how to align vertically: there is no `valign`,
 * and `style` reaches a `span` but never a `td`. So cells of different heights
 * settle at different baselines and the rows look broken. One line each was the
 * first fix and it made the clock wrap instead, because bar, number and time on
 * one line is wider than the hover gives a column. Two lines everywhere is the
 * shape that both fits and lines up.
 */
function twoLines(first, second) {
  return `<td>${first}<br><small>${second || "&nbsp;"}</small>${GUTTER}</td>`;
}

/** One window: the bar and the number, with when it comes back beneath. */
function windowCell(window, now) {
  if (!window) return twoLines("–", "");
  const pct = Math.round(window.pct);
  // Hard spaces throughout: a break inside "1h 12m" would put the "12m" on a
  // line of its own, which is the wrap this is here to prevent.
  const left = countdown(window.resetsAt, now).replaceAll(" ", "&nbsp;");
  return twoLines(`${bar(pct)}&nbsp;${pct}%`, left);
}

/** A command link, which a trusted hover renders as a clickable word. */
function link(text, command, ...args) {
  const query = args.length > 0 ? `?${encodeURIComponent(JSON.stringify(args))}` : "";
  return `[${text}](command:${command}${query})`;
}

/**
 * The same, as HTML.
 *
 * Markdown is not processed inside a raw HTML block, so a `[text](command:…)`
 * in a table cell renders as those literal characters. Inside the table
 * everything has to be HTML, including the links and the bold.
 */
function anchor(text, command, ...args) {
  const query = args.length > 0 ? `?${encodeURIComponent(JSON.stringify(args))}` : "";
  return `<a href="command:${command}${query}">${escapeHtml(text)}</a>`;
}

/**
 * The hover panel, in the order a glance needs it: where new sessions start
 * and the one thing to do about it; the router and sync, each with its next
 * step; every account's windows; then the notes and the footer actions.
 *
 * This is the popup, and it is a hover because that is the only anchored
 * surface an extension has. There is no API to open a hover on click, so the
 * rich view lives here and the click opens the menu.
 *
 * @param {{entries?: Array<object>, chosen?: {account: string, pinned: boolean, followed: boolean} | null, busy?: Record<string, object>, problem?: "down" | "update" | "failed" | null, detail?: string | null, now?: number, router?: object | null, sync?: object | null, editorClaude?: boolean}} args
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
    link("$(list-unordered) Menu", "zclaude.pick"),
  ].join("&nbsp;&nbsp;·&nbsp;&nbsp;");
  const blocks = [
    headline({ entries, chosen }).join("\n"),
    missing,
    routerLine(router),
    syncLine(sync, now),
    table,
    ...notes({ entries, now }),
    "---",
    footer,
  ];
  return blocks.filter(Boolean).join("\n\n");
}

/** What changes the reading of the numbers: a default login signed in elsewhere, a profile on the wrong account, two names for one account. */
function notes({ entries, now }) {
  return [defaultLoginChange(entries, now), ...sharedAccountLines(profilesOf(entries)).map(escapeHtml)].filter(Boolean);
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

/**
 * Where each starting account's sessions are answered now, from the router's
 * ledger (`router status --json`, serving.accounts): start name to the account
 * serving it. Empty when the router is off or nothing answered lately.
 * @param {{enabled?: boolean, serving?: {accounts?: Array<{session: string | null, account: string}>}} | null} router
 * @returns {Map<string, string>}
 */
function servedOn(router) {
  const out = new Map();
  if (!router?.enabled) return out;
  const accounts = router.serving?.accounts ?? [];
  for (const one of accounts) if (one.session && one.account) out.set(one.session, one.account);
  return out;
}

/** The accounts answering any session now, each with the starting accounts it is standing in for. */
function inUseBy(router) {
  const out = new Map();
  for (const [session, account] of servedOn(router)) {
    const standing = out.get(account) ?? [];
    if (session !== account) standing.push(session);
    out.set(account, standing);
  }
  return out;
}

/** The table itself, as HTML, because a hover renders one and nothing else does. */
function accountTable({ entries, usage, busy, current, pinned, now, router = null }) {
  const names = windowNames(entries, usage);
  const head = ["", ...names.map(columnTitle), "", ""].map((name) => `<th>${escapeHtml(name)}${GUTTER}</th>`).join("");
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
    twoLines(`${tick}<b>${title}</b>`, escapeHtml(credit || organisationOf(entry))),
    cells,
    twoLines(sessionsCell(busy[entry.name]), ""),
    actionCell({ entry, here, pinned, usage: own, routing }),
    "</tr>",
  ].join("");
}

/** A codicon inside the table's HTML, where `$(name)` is not expanded. */
function icon(name) {
  return `<span class="codicon codicon-${name}"></span>`;
}

/** How many sessions run on an account: a filled dot while one works, a hollow one while all wait. */
function sessionsCell(counts) {
  if (!counts?.total) return "";
  return `${icon(counts.working > 0 ? "circle-filled" : "circle-outline")}&nbsp;${counts.total}`;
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
 * What tells two profiles on one address apart: the organisation.
 *
 * The full "vipinr@hoomanely.com · Hoomanely Inc" under every name would make
 * the first column wider than the three usage columns put together, and the
 * address is already named in full above the table. The organisation is the
 * part that differs, except when it does not. Two profiles signed in to one
 * account carry the same organisation and the same numbers, so the cell says
 * which other profile this one is, which is the only thing left that differs.
 */
function organisationOf(profile) {
  // A profile signed in to an account it is not for is the one state where the
  // organisation on screen is actively misleading: it is the wrong account's.
  if (profile.binding?.state === "drifted") return "wrong account";
  const twin = profile.sameAccountAs ?? [];
  if (twin.length > 0) return `= ${twin.join(", ")}`;
  const account = accountOf(profile);
  const parts = account.split(" · ");
  return parts.length > 1 ? parts.at(-1) : account;
}

/**
 * Two names for one account, said in a sentence above the table.
 *
 * The table cannot carry this on its own. Both rows report the one quota, so
 * every number matches to the percentage point, and matching numbers with no
 * explanation read as a fault in the numbers rather than as the truth about
 * the accounts. One line per group, whichever row is met first.
 * @param {Array<{name: string, sameAccountAs?: string[], binding?: {state?: string, boundTo?: string, signedInAs?: string}}>} profiles
 * @returns {string[]}
 */
function sharedAccountLines(profiles) {
  const seen = new Set();
  const lines = [];
  for (const profile of profiles) {
    // A profile is an account. One signed in to a different one still answers
    // with numbers, so nothing about the row looks wrong; the numbers are
    // simply another plan's.
    if (profile.binding?.state === "drifted") {
      lines.push(
        `$(warning) ${profile.name} is for ${profile.binding.boundTo} but is signed in as ${profile.binding.signedInAs}. Its numbers are the wrong account's.`,
      );
    }
    const twin = profile.sameAccountAs ?? [];
    if (twin.length === 0) continue;
    // Not `toSorted`: the editor's Node can be 18, where it does not exist.
    const group = [profile.name, ...twin];
    group.sort((a, b) => a.localeCompare(b));
    const key = group.join("|");
    if (seen.has(key)) continue;
    seen.add(key);
    lines.push(`$(info) ${group.join(" and ")} are one account: their rows show one quota.`);
  }
  return lines;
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

/** Claude Code's own VS Code extension, whose sessions zclaude chooses the account for. */
const CLAUDE_CODE_EXTENSION = "anthropic.claude-code";

/** Whether the daemon answered that Claude Code is not installed on this machine. */
function claudeMissing(error) {
  return Boolean(error) && String(error.message).includes("`claude` command was not found");
}

/** The hover when Claude Code is missing: zclaude has nothing to do without it. */
function claudeMissingPanel() {
  return [
    "**zclaude** needs Claude Code, which is not installed on this machine.",
    "",
    "Install it, then reload this window:",
    "",
    "`curl -fsSL https://claude.ai/install.sh | bash`",
  ].join("\n");
}

/** How long ago, short: "12 s ago", "4 min ago", "3 h ago". */
function ago(iso, now = Date.now()) {
  const at = Date.parse(iso ?? "");
  if (!Number.isFinite(at)) return "";
  const seconds = Math.max(0, Math.round((now - at) / 1000));
  if (seconds < 90) return `${seconds} s ago`;
  if (seconds < 90 * 60) return `${Math.round(seconds / 60)} min ago`;
  return `${Math.round(seconds / 3600)} h ago`;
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

/** The router's rows in the menu: its three states, the current one ticked. */
function routerItems(router) {
  if (!router) return [];
  const current = router.enabled ? (router.anthropic === "balanced" ? "balanced" : "sticky") : "off";
  const mark = (state) => (current === state ? "$(check)" : "$(blank)");
  return [
    { label: "Router", kind: -1 },
    {
      label: `${mark("sticky")} Sticky`,
      description: "each session keeps its account; helpers take subagent work",
      action: ACTIONS.routerSticky,
      here: current === "sticky",
    },
    {
      label: `${mark("balanced")} Balanced`,
      description: "spread every request across your accounts",
      action: ACTIONS.routerBalanced,
      here: current === "balanced",
    },
    {
      label: `${mark("off")} Off`,
      description: "straight to Anthropic on the account in use",
      action: ACTIONS.routerOff,
      here: current === "off",
    },
  ];
}

/** One account's line in the menu: its windows and what runs on it, or why there are none. */
function accountDescription(entry, usage, counts) {
  const running = counts?.total
    ? `${counts.working > 0 ? "$(circle-filled)" : "$(circle-outline)"} ${counts.total}`
    : "";
  return [menuUsage(usage) || shortAccount(entry), running].filter(Boolean).join(" ".repeat(3));
}

/** "5h 54% · wk 42%", with a model's own week only once it has been used. */
function menuUsage(usage) {
  if (!usage || Object.hasOwn(STATES, usage.state)) return usageText(usage);
  const used = (usage.scoped ?? []).filter((scope) => Math.round(scope.pct) > 0);
  return usageText({ ...usage, scoped: used });
}

/** "vipinr · Hoomanely Inc", for a row with no numbers to show. */
function shortAccount(entry) {
  const account = accountOf(entry);
  return account.replace(/@[^ ]+/u, "");
}

/** "Sign in another machine…", once sync is on and another machine syncs. */
function signInMachineRow(sync) {
  if (!sync?.enabled || (sync.machines ?? []).length === 0) return [];
  return [
    {
      label: "$(device-desktop) Sign in another machine…",
      description: "its Claude accounts, from this browser",
      action: ACTIONS.syncLogin,
    },
  ];
}

/**
 * The menu: where new sessions start (Auto, the default login, every
 * profile), this folder's pin, the router, and the rest. Each section is
 * labelled, every row is one line, and the current choice is ticked.
 *
 * @param {{entries?: Array<object>, chosen?: {account: string, pinned: boolean} | null, folder?: string | null, auto?: {profile?: string, reason?: string} | null, busy?: Record<string, object>, router?: object | null, sync?: object | null}} args
 */
function quickPickItems({
  entries = [],
  chosen = null,
  folder = null,
  auto = null,
  busy = {},
  router = null,
  sync = null,
}) {
  const usage = usageByName(entries);
  const current = chosen?.account ?? DEFAULT_LOGIN;
  const mark = (here) => (here ? "$(check)" : "$(blank)");
  const accounts = entries
    .filter((entry) => entry.primary !== false)
    .map((entry) => {
      const needsSignIn = NEEDS_SIGN_IN.has(usage[entry.name]?.state);
      const drifted = entry.binding?.state === "drifted" ? `$(warning) signed in as ${entry.binding.signedInAs}` : null;
      return {
        label: `${mark(entry.name === current)} ${entry.name === DEFAULT_LOGIN ? "Default login" : entry.name}`,
        description:
          drifted ??
          (needsSignIn ? "$(key) sign in needed" : accountDescription(entry, usage[entry.name], busy[entry.name])),
        action: ACTIONS.use,
        name: entry.name,
        here: entry.name === current,
        needsSignIn,
      };
    });
  const pinning = folder
    ? [
        { label: "This folder", kind: -1 },
        chosen?.pinned
          ? { label: "$(pinned) Unpin", description: "follow the machine's account again", action: ACTIONS.unpin }
          : { label: "$(pin) Pin to an account…", description: "only sessions in this folder", action: ACTIONS.pin },
      ]
    : [];
  const syncRow = sync?.enabled
    ? { label: "$(cloud) Sync now", action: ACTIONS.syncNow }
    : { label: "$(cloud) Set up sync…", description: "same profiles on your other machines", action: ACTIONS.syncOn };
  return [
    { label: "New sessions start on", kind: -1 },
    {
      label: `${mark(current === AUTO)} $(sparkle) Auto`,
      description: auto?.profile ? `ranked first now: ${auto.profile}` : "the account the router ranks first",
      action: ACTIONS.use,
      name: AUTO,
      here: current === AUTO,
    },
    ...accounts,
    ...pinning,
    ...routerItems(router),
    { label: "More", kind: -1 },
    ...(sync ? [syncRow] : []),
    ...signInMachineRow(sync),
    { label: "$(add) Add account…", action: ACTIONS.add },
    { label: "$(trash) Remove account…", action: ACTIONS.remove },
    { label: "$(refresh) Refresh usage", action: ACTIONS.refresh },
    {
      label: "$(debug-disconnect) Turn zclaude off",
      description: "every session on your default login",
      action: ACTIONS.off,
    },
  ];
}

module.exports = {
  CLAUDE_CODE_EXTENSION,
  claudeMissing,
  claudeMissingPanel,
  ACTIONS,
  AUTO,
  CONFIG_DIR_VAR,
  DEFAULT_LOGIN,
  PROBLEMS,
  accountOf,
  bar,
  busyByName,
  busyText,
  configDirOf,
  countdown,
  creditsText,
  defaultEntry,
  escapeHtml,
  hoverPanel,
  localTime,
  outdatedText,
  pinFor,
  profileForDir,
  profilesOf,
  quickPickItems,
  routerItems,
  routerLine,
  selection,
  severity,
  sharedAccountLines,
  statusBarText,
  syncLine,
  usageByName,
  withUsage,
  usageText,
  withoutConfigDir,
};
