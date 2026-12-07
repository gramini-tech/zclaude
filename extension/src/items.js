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
 * The first zclaude whose `list --json` carries the default login and every
 * profile's `dir`, which is how a workspace is matched to a profile. Raised
 * whenever this extension starts calling something an older zclaude lacks.
 */
const MINIMUM_ZCLAUDE = "0.3.0";

/** The name `zclaude list` gives the login plain `claude` uses. */
const DEFAULT_LOGIN = "claude";

/** The variable Claude Code's own extension honours, through its own setting. */
const CONFIG_DIR_VAR = "CLAUDE_CONFIG_DIR";

const ACTIONS = Object.freeze({
  auto: "zclaude.action.auto",
  useDefault: "zclaude.action.useDefault",
  use: "zclaude.action.use",
  refresh: "zclaude.action.refresh",
  add: "zclaude.action.add",
  remove: "zclaude.action.remove",
});

/**
 * -1, 0 or 1, comparing dotted versions numerically. "0.2.9" is older than
 * "0.2.10", which a string comparison gets backwards.
 */
function compareVersions(a, b) {
  const parts = (text) =>
    String(text ?? "")
      .split(".")
      .map((part) => Number(part) || 0);
  const [left, right] = [parts(a), parts(b)];
  for (let index = 0; index < Math.max(left.length, right.length); index += 1) {
    const difference = (left[index] ?? 0) - (right[index] ?? 0);
    if (difference !== 0) return difference > 0 ? 1 : -1;
  }
  return 0;
}

/** Does this zclaude have what the extension needs? */
function isSupported(version) {
  return Boolean(version) && compareVersions(version, MINIMUM_ZCLAUDE) >= 0;
}

/** What to say about a zclaude that predates this extension. */
function outdatedText(version) {
  return version
    ? `zclaude ${version} is older than ${MINIMUM_ZCLAUDE}, which is what this build of the extension needs.`
    : `This needs zclaude ${MINIMUM_ZCLAUDE} or newer.`;
}

/**
 * The account line for a profile, as `zclaude profile list --json` gives it.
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

/**
 * Whether a workspace can be pointed at this profile at all.
 *
 * A Z.ai profile's login is an endpoint and a key, which only reach Claude
 * Code through the environment. Pinning one would mean writing the key into
 * settings.json as plain text, so it is refused and the terminal is the route.
 *
 * @param {{provider?: string}} profile
 * @returns {{ok: boolean, reason: string | null}}
 */
function canPin(profile) {
  if (profile?.provider === "zai") {
    return {
      ok: false,
      reason: "its login is an endpoint and a key, which only reach Claude Code through the terminal",
    };
  }
  return { ok: true, reason: null };
}

/** Wording for the Z.ai refusal, one spelling for the hover, the list and the command. */
function zaiRefusal(name) {
  return `"${name}" is a Z.ai plan. Its key would have to be written into settings as plain text, so run \`zclaude ${name}\` in a terminal instead.`;
}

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

/** The array with CLAUDE_CONFIG_DIR set to `dir` and every other entry untouched. */
function withConfigDir(variables, dir) {
  const list = Array.isArray(variables) ? variables : [];
  const entry = { name: CONFIG_DIR_VAR, value: dir };
  const first = list.findIndex((one) => one?.name === CONFIG_DIR_VAR);
  if (first === -1) return [...list, entry];
  // In place when it was there, so a person's own ordering survives.
  return list.flatMap((one, index) => {
    if (one?.name !== CONFIG_DIR_VAR) return [one];
    return index === first ? [entry] : [];
  });
}

/** The array without CLAUDE_CONFIG_DIR, or null when nothing is left and the setting should go. */
function withoutConfigDir(variables) {
  const others = (Array.isArray(variables) ? variables : []).filter((one) => one?.name !== CONFIG_DIR_VAR);
  return others.length > 0 ? others : null;
}

/**
 * Which profile this workspace is pinned to: the entry whose `dir` is the
 * workspace's CLAUDE_CONFIG_DIR. Null when it sets none (the default login is
 * in use) or sets a directory zclaude does not know.
 */
function pinnedProfile(variables, entries) {
  const dir = configDirOf(variables);
  if (!dir) return null;
  const wanted = normaliseDir(dir);
  const match = entries.find((entry) => entry.name !== DEFAULT_LOGIN && normaliseDir(entry.dir) === wanted);
  return match?.name ?? null;
}

/** `{name: usage}` from `list --json --usage`, which carries usage on each entry. */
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
 * src/usage/when.js rather than importing it — the extension is a separate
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
 * something. Figure spaces are that something — fixed width, and invisible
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
 * A hover's cell cannot be told how to align vertically — there is no `valign`,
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
 * The hover panel: every account, its windows, its sessions, and the things
 * you can do to it.
 *
 * This is the popup, and it is a hover because that is the only anchored
 * surface an extension has. There is no API to open a hover on click, so the
 * rich view lives here and the click opens a plain list for picking.
 *
 * @param {{entries?: Array<object>, pinned?: string | null, pinnedDir?: string | null, busy?: Record<string, object>, version?: string | null, now?: number, error?: string | null}} args
 */
function hoverPanel({
  entries = [],
  pinned = null,
  pinnedDir = null,
  busy = {},
  version,
  now = Date.now(),
  error = null,
}) {
  const lines = ["**zclaude**: the account this workspace's Claude Code uses", ""];
  if (version !== undefined && !isSupported(version)) {
    lines.push(outdatedText(version), "", link("Update zclaude", "zclaude.pick"));
    return lines.join("\n");
  }
  if (error && entries.length === 0) {
    lines.push(`The accounts could not be read: ${escapeHtml(error)}`, "");
    return lines.join("\n");
  }
  lines.push(usingLine({ entries, pinned, pinnedDir }), "");
  const profiles = profilesOf(entries);
  for (const line of sharedAccountLines(profiles)) lines.push(escapeHtml(line), "");
  const usage = usageByName(entries);
  if (entries.length > 0) lines.push(accountTable({ entries, usage, busy, pinned, now }), "");
  const credit = entries.map((entry) => creditsText(usage[entry.name]?.credits)).find(Boolean);
  if (credit) lines.push(escapeHtml(credit), "");
  lines.push(
    [
      link("$(sync) Refresh", "zclaude.refresh"),
      link("$(add) Add", "zclaude.add"),
      link("$(trash) Remove", "zclaude.remove"),
    ].join(" · "),
  );
  return lines.join("\n");
}

/** One sentence naming the account this workspace's Claude Code starts on. */
function usingLine({ entries, pinned, pinnedDir }) {
  if (pinned) return `This workspace uses **${escapeHtml(pinned)}**.`;
  if (pinnedDir) {
    return `$(warning) This workspace sets CLAUDE_CONFIG_DIR to ${escapeHtml(pinnedDir)}, which is not a zclaude profile.`;
  }
  const fallback = defaultEntry(entries);
  const who = fallback && fallback.signedIn !== false ? ` (${escapeHtml(accountOf(fallback))})` : "";
  return `This workspace uses your default login${who}.`;
}

/** The table itself, as HTML, because a hover renders one and nothing else does. */
function accountTable({ entries, usage, busy, pinned, now }) {
  const names = windowNames(entries, usage);
  const head = ["", ...names, "", ""].map((name) => `<th>${escapeHtml(name)}${GUTTER}</th>`).join("");
  const rows = entries.map((entry) => profileRow({ entry, usage, busy, pinned, names, now }));
  return `<table><tr>${head}</tr>${rows.join("")}</table>`;
}

function profileRow({ entry, usage, busy, pinned, names, now }) {
  const own = usage[entry.name];
  const stopped = own && Object.hasOwn(STATES, own.state) ? STATES[own.state] || "no usage" : "";
  const cells = stopped
    ? `<td colspan="${names.length}">${escapeHtml(stopped)}<br><small>&nbsp;</small></td>`
    : names.map((name) => windowCell(windowOf(own, name), now)).join("");
  const counts = busy[entry.name];
  const sessions = counts?.total ? `${counts.total} ${counts.working > 0 ? "active" : "open"}` : "";
  const isDefault = entry.name === DEFAULT_LOGIN;
  const here = isDefault ? pinned === null : entry.name === pinned;
  const tick = here ? '<span class="codicon codicon-check"></span>&nbsp;' : "";
  const title = isDefault ? "default login" : escapeHtml(entry.name);
  return [
    "<tr>",
    twoLines(`${tick}<b>${title}</b>`, escapeHtml(organisationOf(entry))),
    cells,
    twoLines(sessions, ""),
    actionCell({ entry, here, usage: own }),
    "</tr>",
  ].join("");
}

/** What the last column offers for one row. */
function actionCell({ entry, here, usage }) {
  const isDefault = entry.name === DEFAULT_LOGIN;
  const needsSignIn = NEEDS_SIGN_IN.has(usage?.state) || (isDefault && entry.signedIn === false);
  // A broken login is offered a way out ahead of anything else. The default
  // login belongs to Claude Code, which asks for its own sign-in.
  if (needsSignIn) {
    return twoLines(isDefault ? "Claude Code asks" : anchor("sign in", "zclaude.signIn", entry.name), "");
  }
  if (isDefault) return twoLines(here ? "in use here" : "", "");
  if (here) return twoLines("in use here", anchor("use default", "zclaude.useDefault"));
  if (!canPin(entry).ok) return twoLines("terminal", "");
  return twoLines(anchor("use here", "zclaude.useHere", entry.name), "");
}

/**
 * What tells two profiles on one address apart: the organisation.
 *
 * The full "vipinr@hoomanely.com · Hoomanely Inc" under every name would make
 * the first column wider than the three usage columns put together, and the
 * address is already named in full above the table. The organisation is the
 * part that differs — except when it does not. Two profiles signed in to one
 * account carry the same organisation and the same numbers, so the cell says
 * which other profile this one is, which is the only thing left that differs.
 */
function organisationOf(profile) {
  // A profile signed in to an account it is not for is the one state where the
  // organisation on screen is actively misleading: it is the wrong account's.
  if (profile.binding?.state === "drifted") return "wrong account";
  const twin = profile.sameAccountAs ?? [];
  if (twin.length > 0) return `same as ${twin.join(", ")}`;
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
    lines.push(`$(warning) ${group.join(" and ")} are one account, so those rows report one quota.`);
  }
  return lines;
}

/**
 * The status bar: the profile this workspace is pinned to, else the default
 * login's account. The name comes first because a status bar is a row of other
 * people's icons, and a bare address identifies nothing.
 * @param {{entries?: Array<object>, pinned?: string | null, pinnedDir?: string | null, version?: string | null}} [args]
 */
function statusBarText({ entries = [], pinned = null, pinnedDir = null, version } = {}) {
  if (version !== undefined && !isSupported(version)) return "zc $(warning)";
  if (pinned) return `zc ${pinned}`;
  if (pinnedDir) return "zc $(question)";
  const fallback = defaultEntry(entries);
  if (!fallback) return "zc";
  if (fallback.signedIn === false) return "zc $(circle-slash)";
  return `zc ${shortLabel(fallback) ?? "default"}`;
}

/**
 * The click list: Auto, the default login, every profile, then the actions.
 *
 * @param {{entries?: Array<object>, pinned?: string | null, auto?: {profile?: string, reason?: string} | null, busy?: Record<string, object>}} args
 */
function quickPickItems({ entries = [], pinned = null, auto = null, busy = {} }) {
  const usage = usageByName(entries);
  const mark = (here) => (here ? "$(check) " : "$(blank) ");
  const running = (name) => busyText(busy[name]);
  const rows = entries.map((entry) => {
    const isDefault = entry.name === DEFAULT_LOGIN;
    const here = isDefault ? pinned === null : entry.name === pinned;
    const can = canPin(entry);
    const twin = entry.sameAccountAs ?? [];
    const drifted =
      entry.binding?.state === "drifted"
        ? `$(warning) signed in as ${entry.binding.signedInAs}, not ${entry.binding.boundTo}`
        : null;
    const detail = [
      can.ok ? null : `$(circle-slash) ${can.reason}`,
      drifted,
      twin.length > 0 ? `$(warning) the same account as ${twin.join(", ")}` : null,
    ].filter(Boolean);
    return {
      label: `${mark(here)}${isDefault ? "Default login" : entry.name}`,
      description: [accountOf(entry), running(entry.name)].filter(Boolean).join(" ".repeat(3)),
      detail: detail.join("  ") || undefined,
      action: isDefault ? ACTIONS.useDefault : ACTIONS.use,
      name: entry.name,
      usable: can.ok,
      reason: can.reason,
      here,
      needsSignIn: NEEDS_SIGN_IN.has(usage[entry.name]?.state),
    };
  });
  return [
    {
      label: "$(sparkle) Auto",
      description: auto?.profile ? `would use ${auto.profile}` : "the account with the most room",
      detail: auto?.reason ?? "picks whichever account has the most room left",
      action: ACTIONS.auto,
    },
    ...rows,
    { label: "", kind: -1 },
    { label: "$(sync) Refresh usage", action: ACTIONS.refresh },
    { label: "$(add) Add a profile…", action: ACTIONS.add, detail: "opens a terminal: signing in needs one" },
    { label: "$(trash) Remove a profile…", action: ACTIONS.remove },
  ];
}

module.exports = {
  ACTIONS,
  CONFIG_DIR_VAR,
  DEFAULT_LOGIN,
  MINIMUM_ZCLAUDE,
  accountOf,
  bar,
  busyText,
  canPin,
  compareVersions,
  configDirOf,
  countdown,
  creditsText,
  defaultEntry,
  escapeHtml,
  hoverPanel,
  isSupported,
  localTime,
  outdatedText,
  pinnedProfile,
  profilesOf,
  quickPickItems,
  severity,
  sharedAccountLines,
  statusBarText,
  usageByName,
  usageText,
  withConfigDir,
  withoutConfigDir,
  zaiRefusal,
};
