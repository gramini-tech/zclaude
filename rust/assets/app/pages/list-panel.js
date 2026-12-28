// The list of a session: what is to be done, by whom and how each item stands, as the daemon works it
// out (`GET sessions/{id}/list`), and all that happened to one of them. It is asked for only while
// somebody has it open.

import { enc } from "../api.js";
import { el, table } from "../dom.js";
import { agoText, clock, lengthText, rightNow } from "../format.js";
import { fold } from "../blocks.js";

/** The states that somebody has to look at. */
const HOT = new Set(["errored", "timed out", "orphaned", "idle"]);
const SETTLE_MS = 250;

/** `6 min of 15 min`; an item nobody has begun has taken nothing. */
export const timeText = (row) =>
  row.spent_ms > 0 ? `${lengthText(row.spent_ms)} of ${lengthText(row.within_ms)}` : `${lengthText(row.within_ms)} given`;

/** `attempt 2, high effort`, where that is not the usual. */
export const roomText = (row) =>
  [row.attempt > 1 ? `attempt ${row.attempt}` : "", row.effort ? `${row.effort} effort` : ""].filter(Boolean).join(", ");

/** How far a list is: `4/6 verified`, then what needs somebody. */
export function countText(now) {
  const total = (now.open ?? 0) + (now.closed ?? 0);
  if (total === 0) return "";
  const marks = [
    [now.urgent, "urgent"],
    [now.errored, "errored"],
    [now.late, "over time"],
  ];
  const hot = marks.filter(([count]) => count > 0).map(([count, word]) => `${count} ${word}`);
  return [`${now.closed}/${total} verified`, ...hot].join(", ");
}

/** The cells of one item. */
export function rowCells(row, now) {
  const tone = HOT.has(row.state) || row.rank === 0 ? "refused" : "";
  const state = el("span", { class: tone, text: row.state });
  const why = row.why ? el("span", { class: "muted small", text: ` ${row.why}` }) : null;
  const said = row.status ? el("div", { class: "small", text: `${row.status} (${agoText(row.status_ms, now)})` }) : null;
  const words = row.words ? el("span", { class: "muted small", text: ` “${row.words}”` }) : null;
  const room = roomText(row) ? el("div", { class: "muted small", text: roomText(row) }) : null;
  return [
    String(row.rank),
    row.id,
    el("span", {}, el("span", { text: row.text }), words),
    row.kind ?? "",
    el("span", {}, state, why, said),
    agoText(row.since_ms, now),
    el("span", {}, el("span", { class: "nowrap", text: timeText(row) }), room),
    row.owner ?? "lead",
    row.check ?? "",
  ];
}

const COLUMNS = ["Priority", "Item", "What", "Kind", "State", "Since", "Time", "Whose", "Shown by"];

/** `api` answers for the session `id`. `changed()` says that the list may be another now. */
export function createListPanel({ api, id }) {
  const path = `/sessions/${enc(id)}/list`;
  const body = el("div", { class: "fold-body" });
  const summary = el("summary", { text: "List" });
  const node = el("details", { class: "fold list-panel", hidden: true }, summary, body);
  /** The items whose history is open. */
  const opened = new Set();
  let settling = 0;
  let asked = 0;

  /** One item's history, read when it is opened. */
  function life(row) {
    const steps = el("div", { class: "fold-body", text: "reading…" });
    const read = async () => {
      try {
        const got = await api.get(`${path}?item=${enc(row.id)}`);
        const rows = got.steps.map((step) => [clock(step.at_ms), step.by, step.said]);
        steps.replaceChildren(table(["When", "Who", "What"], rows));
      } catch (error) {
        steps.replaceChildren(el("p", { class: "refused", text: error.message }));
      }
    };
    const history = fold(`history of ${row.id}`, () => [steps], { cls: "fold fact" });
    history.addEventListener("toggle", () => {
      if (!history.open) opened.delete(row.id);
      else {
        opened.add(row.id);
        read();
      }
    });
    if (opened.has(row.id)) history.open = true;
    return history;
  }

  async function read() {
    asked += 1;
    const mine = asked;
    try {
      const { rows } = await api.get(path);
      // A later question was answered first.
      if (mine !== asked) return;
      const now = rightNow();
      body.replaceChildren(
        table(
          COLUMNS,
          rows.map((row) => rowCells(row, now)),
        ),
        ...rows.map(life),
      );
    } catch (error) {
      if (mine === asked) body.replaceChildren(el("p", { class: "refused", text: error.message }));
    }
  }

  node.addEventListener("toggle", () => {
    if (node.open) read();
  });

  return {
    node,
    /** `now` is what the daemon says of the session. */
    update(now) {
      const says = countText(now);
      node.hidden = says === "";
      summary.textContent = `List: ${says}`;
    },
    /** Read again, once for a burst of changes, where somebody looks. */
    changed() {
      if (!node.open) return;
      settling ||= setTimeout(() => {
        settling = 0;
        if (node.open) read();
      }, SETTLE_MS);
    },
    stop: () => clearTimeout(settling),
  };
}

const why = (words) => (words ? ` (${words})` : "");

/** What a change says of `item`: `[symbol, words]`; `null` where nobody needs to read it. */
const SAYS = {
  add: (change, item) => ["☐", `listed ${item}`],
  start: (_, item) => ["▸", `begun ${item}`],
  set: (change, item) => [
    "·",
    `changed ${item}${why(
      Object.entries(change)
        .filter(([key, value]) => key !== "do" && value !== null && value !== undefined)
        .map(([key, value]) => `${key.replace("_min", "")} ${setText(value)}`)
        .join(", "),
    )}`,
  ],
  done: (_, item) => ["✔", `complete ${item}`],
  close: (_, item) => ["✔", `verified ${item}`],
  verify: (change, item) => [change.ok ? "✔" : "✘", `${change.ok ? "verified" : "not done"} ${item}${why(change.shown)}`],
  fail: (_, item) => ["!", `errored ${item}`],
  cancel: (change, item) => ["–", `cancelled ${item}${why(change.why)}`],
  drop: (change, item) => ["–", `cancelled ${item}${why(change.owner_words)}`],
  give: (change, item) => ["→", `reassigned ${item} (to ${change.to})`],
  noticed: () => null,
};

function setText(value) {
  if (Array.isArray(value)) return value.length > 0 ? value.join(" ") : "none";
  if (typeof value !== "object") return String(value);
  if ("why" in value) return value.why || "none";
  return Object.entries(value).flat().join(" ");
}

/** A `listed` event as `[symbol, words]`; `texts` keeps what each item is called. */
export function listedText({ item, change }, texts) {
  if (change.do === "add") texts.set(item, change.text);
  const text = texts.get(item);
  const say = SAYS[change.do] ?? ((other, name) => ["·", `${other.do} ${name}`]);
  return say(change, text ? `${item}: ${text}` : item);
}
