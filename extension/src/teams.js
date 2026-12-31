// What every team of every machine is doing, from `GET machines`: which wait for an answer and which
// work, what the third status bar item says of them, the rows of the Sessions list, and a question as
// the editor asks it. A child counts for its root only; its questions count.
//
// Pure: no VS Code, no daemon.

"use strict";

const { escapeHtml, quiet } = require("./html.js");
const { rightNow } = require("./time.js");

/** The longest line a message of the editor shows, of which one part may be what a permission is for. */
const LINE_CHARS = 160;
/** The most options a question offers as buttons. */
const BUTTON_OPTIONS = 3;

/** What the item and the list put before a team, by its state (session/reading.rs). */
const MARKS = Object.freeze({
  waiting: "$(question)",
  working: "$(sync~spin)",
  queued: "$(watch)",
  failed: "$(error)",
  idle: "$(blank)",
  closed: "$(archive)",
  away: "$(debug-disconnect)",
});

/**
 * Teams by the session a person talks to: `{ lead, members }`. A member whose lead is not listed
 * stands for itself. `rows` is the `teams` of each machine of `GET machines`, one after the other.
 * @param {Array<any> | null | undefined} rows
 * @returns {Array<{lead: any, members: Array<any>}>}
 */
function teamsOf(rows) {
  if (!Array.isArray(rows)) return [];
  const byRoot = new Map();
  for (const row of rows) {
    const { id, root = id } = row?.opened ?? {};
    if (!root) continue;
    const team = byRoot.get(root) ?? { lead: null, members: [] };
    if (id === root) team.lead = row;
    else team.members.push(row);
    byRoot.set(root, team);
  }
  return [...byRoot.values()].map(({ lead, members }) =>
    lead ? { lead, members } : { lead: members[0], members: members.slice(1) },
  );
}

/** What a session is called: its id, after its machine's when that is another one. */
const nameOf = (row) => (row.at ? `${row.at.id}/${row.opened?.id}` : row.opened?.id);

/** Whether a team's machine cannot be reached now: nothing it says is current, and it takes no answer. */
const isAway = (team) => team.lead.at?.up === false;

/** A team's rows: the one a person talks to, then its members. */
const rowsOf = (team) => [team.lead, ...team.members];

/**
 * The questions open on a team, the one that has waited longest first, each with the row that asked
 * it: a member's question is answered on the member. A wait of unknown length is last.
 */
function asksOf(team) {
  if (isAway(team)) return [];
  return rowsOf(team)
    .flatMap((row) =>
      (Array.isArray(row.now?.asks) ? row.now.asks : []).map((ask) => ({
        ask,
        row,
        since: ask.at_ms ?? row.now?.at_ms ?? 0,
      })),
    )
    .toSorted((a, b) => (a.since || Infinity) - (b.since || Infinity));
}

/** The last sign of life of any of a team's rows. */
function lastOf(team) {
  return Math.max(0, ...rowsOf(team).map((row) => Number(row.now?.at_ms) || 0));
}

/** What a team is doing: it waits while any of its rows has a question, works while any of them works. */
function stateOf(team) {
  if (isAway(team)) return "away";
  if (team.asks.length > 0) return "waiting";
  return rowsOf(team).some((row) => row.now?.state === "working") ? "working" : (team.lead.now?.state ?? "idle");
}

/** The name of a folder as a person says it: the last part of its path, on any system. */
function projectOf(team) {
  const parts = String(team.lead.opened?.cwd ?? "").split(/[\\/]/u);
  return parts.findLast(Boolean) ?? "?";
}

/** The project, after the name of its machine when that is another one. */
function placeOf(team) {
  return [team.lead.at?.label, projectOf(team)].filter(Boolean).join(" · ");
}

/** The first line of a team's first prompt, or what it has instead. */
function titleOf(team) {
  return team.lead.now?.title || "no message yet";
}

/**
 * The teams by what they are doing: those that wait for an answer (the longest wait first), those
 * that work (the last active first), the rest and the ended, each by last activity.
 * @param {Array<any> | null | undefined} rows
 */
function tallyOf(rows) {
  const teams = teamsOf(rows).map((team) => {
    const asks = asksOf(team);
    return { ...team, asks, last: lastOf(team), state: stateOf({ ...team, asks }) };
  });
  const byState = { waiting: 0, working: 1 };
  const groups = [[], [], [], []];
  for (const team of teams) groups[byState[team.state] ?? (team.state === "closed" ? 3 : 2)].push(team);
  const activity = (a, b) => b.last - a.last;
  const waiting = groups[0].toSorted((a, b) => (a.asks[0]?.since || Infinity) - (b.asks[0]?.since || Infinity));
  return {
    teams,
    waiting,
    working: groups[1].toSorted(activity),
    rest: groups[2].toSorted(activity),
    ended: groups[3].toSorted(activity),
  };
}

/** The item's text: the teams that wait, else those that work; null while neither does. */
function itemText({ waiting, working }) {
  if (waiting.length > 0) return `$(question) ${waiting.length}`;
  if (working.length > 0) return `$(sync~spin) ${working.length}`;
  return null;
}

/** How long ago a moment was, in words; null when it is unknown. */
function ago(ms, now) {
  const minutes = ms ? Math.max(0, Math.round((now - ms) / 60_000)) : null;
  if (minutes === null) return null;
  if (minutes < 1) return "just now";
  if (minutes < 90) return `${minutes} min ago`;
  if (minutes < 60 * 48) return `${Math.round(minutes / 60)} h ago`;
  return `${Math.round(minutes / (60 * 24))} d ago`;
}

/** What a team is doing, with how long. */
function doingOf(team, now) {
  const last = ago(team.last, now) ?? "no sign of life yet";
  switch (team.state) {
    case "waiting": {
      const since = team.asks[0]?.since;
      return since ? `waiting for ${ago(since, now)?.replace(" ago", "")}` : "waiting, for an unknown time";
    }
    case "working":
      return `working, ${last}`;
    case "queued":
      return "waits for room on its machine";
    case "failed":
      return `failed, ${last}`;
    case "away":
      return `its machine is not reached, last seen ${ago(team.lead.at.seen_ms, now) ?? "never"}`;
    case "closed":
      return `ended ${team.last ? ago(team.last, now) : ""}`.trim();
    default:
      return `idle, ${last}`;
  }
}

/**
 * The rows of the Sessions list: the teams that wait, then those that work, then the rest and the
 * ended, each by last activity with this folder's first; then a new session in this folder.
 * @param {{rows?: Array<any> | null, folder?: string | null, now?: number}} args
 * @returns {Array<{label: string, description?: string, detail?: string, id?: string, action?: string, kind?: number}>}
 */
function pickRows({ rows, folder = null, now = rightNow() }) {
  const tally = tallyOf(rows);
  /** @type {Array<[string, Array<any>]>} */
  const sections = [
    ["Waiting for an answer", tally.waiting],
    ["Working", tally.working],
    ["Other sessions", tally.rest],
    ["Ended", tally.ended],
  ];
  const here = (team) => !team.lead.at && team.lead.opened.cwd === folder;
  const row = (team) => ({
    label: `${MARKS[team.state] ?? "$(blank)"} ${titleOf(team)}`,
    description: [
      placeOf(team),
      team.members.length > 0 ? `${team.members.length} member${team.members.length === 1 ? "" : "s"}` : "",
      doingOf(team, now),
    ]
      .filter(Boolean)
      .join(" ".repeat(3)),
    detail: team.lead.opened?.cwd ?? "",
    id: nameOf(team.lead),
  });
  const listed = sections.flatMap(([title, teams]) =>
    teams.length === 0
      ? []
      : [
          { label: `${title} (${teams.length})`, kind: -1 },
          ...teams.toSorted((a, b) => Number(here(b)) - Number(here(a))).map(row),
        ],
  );
  const folders = folder ? "this folder" : "name the folder";
  return [...listed, { label: "$(add) New session in this folder", description: folders, action: "new" }];
}

/**
 * What a machine has room for, in words; what is not known is left out.
 * @param {{load?: number | null, cores?: number | null, room?: number | null, gpus?: {name: string, memory?: {free: number, total: number}}[]}} [is]
 */
function roomOf({ load, cores, room, gpus = [] } = {}) {
  const gb = (/** @type {number} */ bytes) => bytes / 2 ** 30;
  return [
    Number.isSafeInteger(room) ? `room for ${room || "no"} more ${room === 1 ? "team" : "teams"}` : "",
    cores && Number.isFinite(load) ? `load ${load.toFixed(1)} on ${cores} cores` : "",
    ...gpus.map(({ name, memory }) => (memory ? `${name} with ${Math.floor(gb(memory.free))} of ${Math.round(gb(memory.total))} GB free` : name)),
  ]
    .filter(Boolean)
    .join(", ");
}

/**
 * Where a new session can work: this machine, the one with the most room when that is another, then
 * the others that are reached. `at` is what `POST start` takes. Empty when there is only this one.
 * @param {{machines?: Array<any>, most_room?: string} | null | undefined} deck `GET machines`
 * @returns {Array<{label: string, description: string, at: string}>}
 */
function placesOf(deck) {
  const reached = (deck?.machines ?? []).filter((one) => one.up);
  if (reached.length < 2) return [];
  const isMost = (one) => one.id === deck?.most_room;
  return reached
    .toSorted((a, b) => Number(b.me) - Number(a.me) || Number(isMost(b)) - Number(isMost(a)))
    .map((one) => ({
      label: one.me ? `${one.label} (this machine)` : one.label,
      description: [isMost(one) ? "the most room" : "", roomOf(one.is)].filter(Boolean).join(": "),
      at: one.me ? "" : one.id,
    }));
}

/** The item's hover: the teams that wait and those that work, each by title and project. */
function hoverOf({ waiting, working }) {
  const line = (team) => `${escapeHtml(titleOf(team))} ${quiet(escapeHtml(placeOf(team)))}`;
  const count = (teams, verb) =>
    `<b>${teams.length} team${teams.length === 1 ? "" : "s"} ${verb}</b><br>${teams.map(line).join("<br>")}`;
  const click = waiting.length > 0 ? "Click to open the team that has waited longest." : "Click to choose a team.";
  return [
    waiting.length > 0 ? count(waiting, "wait for an answer") : "",
    working.length > 0 ? count(working, working.length === 1 ? "works" : "work") : "",
    click,
  ]
    .filter(Boolean)
    .join("<br><br>");
}

/** Every question open on a machine that is reached, the longest wait first, each with its team and the row that asked it. */
function questionsOf(rows) {
  return (
    teamsOf(rows)
      .flatMap((team) => asksOf(team).map((one) => ({ ...one, team })))
      // A session opened in an editor is asked in the window its own harness has there.
      .filter((one) => one.row.place !== "editor")
      .toSorted((a, b) => (a.since || Infinity) - (b.since || Infinity))
  );
}

/** The first line of some words, cut to what a message holds. */
function lineOf(words) {
  const [line] = String(words ?? "")
    .trim()
    .split("\n", 1);
  return line.length > LINE_CHARS ? `${line.slice(0, LINE_CHARS - 1)}…` : line;
}

/**
 * A question as the editor says it: `{ text, buttons }`, in one line. The question itself, with its
 * whole story, is on the team's page, which "Answer" opens. A permission can be given here only when
 * the line holds all that it is for; so can a choice among a few options.
 * A button without `value` opens the page.
 * @param {{team: any, row: any, ask: any}} one
 */
function questionOf({ team, row, ask }) {
  const who = `${placeOf(team)}${row === team.lead ? "" : " (a member)"}`;
  const open = { title: "Answer" };
  if (ask.want?.kind !== "permit") {
    return { text: `${who} asks: ${askingOf(ask.title)}`, buttons: [open, ...optionButtons(ask)] };
  }
  const title = `${who} asks: ${lineOf(ask.title)}`;
  const lines = [ask.title, ...String(ask.words ?? "").split("\n")].map((line) => line.trim());
  const all = [...new Set(lines.filter((line) => line && !line.startsWith("```")))].join(" · ");
  if (lineOf(all) !== all) return { text: title, buttons: [open] };
  const [first] = ask.want.grants ?? [];
  return {
    text: `${who} asks: ${all}`,
    buttons: [
      ...(first ? [{ title: first.label, value: { allow: 0 } }] : []),
      { title: "Deny", value: { deny: "" } },
      { title: "Open" },
    ],
  };
}

/** The sentence that asks, out of all that a question says, without its Markdown. */
function askingOf(words) {
  const sentences = String(words ?? "").split(/(?<=[.!?][)"'”]?)\s+|\n+/u);
  const asks = sentences.findLast((one) => /\?[)"'”]?$/u.test(one));
  return lineOf((asks ?? String(words ?? "").trim()).replaceAll(/\*\*|`|^[-*#>\s]+/gu, ""));
}

/** The options of a question that is one choice, without room for one's own words, among a few: the recommended one is marked. */
function optionButtons(ask) {
  const form = ask.want?.kind === "form" ? ask.want : {};
  const [field] = form.fields ?? [];
  const { kind, options, many, free } = field?.is ?? {};
  if (kind !== "choice" || many || free || options.length > BUTTON_OPTIONS) return [];
  const recommended = ask.recommended?.[field.key];
  return options.map((option) => ({
    title: `${option.label}${recommended === option.value ? " (recommended)" : ""}`,
    value: { [field.key]: option.value },
  }));
}

module.exports = {
  hoverOf,
  itemText,
  nameOf,
  pickRows,
  placesOf,
  projectOf,
  questionOf,
  questionsOf,
  tallyOf,
  teamsOf,
};
