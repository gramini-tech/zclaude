// The deck: every open question of every machine, the longest wait first and
// answerable where it stands, then how each machine is, one card per team, and
// a way to start one. Read from `GET machines`, whose `teams` are worked out
// from each log on the machine that keeps it.

import { newId, sendOrder, sessionHash } from "../api.js";
import { button, el, inOrder, input, labelled, select, statusLine, text } from "../dom.js";
import { agoText, lengthText, rightNow } from "../format.js";
import { rowsOf } from "../state.js";
import { answeredBy, askCard, assumedRow, createAnswerer } from "../asks.js";
import { countText } from "./list-panel.js";
import { accountOf, project, STATES } from "./session.js";

/** Teams by the session a person talks to: `{lead, members}`, the ones active last first. */
export function teamsOf(rows) {
  const byRoot = new Map();
  const listed = rows ?? [];
  for (const row of listed) {
    const root = row.opened.root ?? row.opened.id;
    const team = byRoot.get(root) ?? { lead: null, members: [] };
    if (row.opened.id === root) team.lead = row;
    else team.members.push(row);
    byRoot.set(root, team);
  }
  // A member whose lead is not listed stands for itself.
  return [...byRoot.values()].map(({ lead, members }) =>
    lead ? { lead, members } : { lead: members[0], members: members.slice(1) },
  );
}

/** Whether what a row says is as old as the last sign of its machine. */
const isAway = (row) => row.at?.up === false;

/**
 * Every open ask of every team that can be reached, the longest wait first: each says (`at_ms`)
 * since when it waits. One on a machine that is away takes no answer now, and is counted there.
 */
export function inbox(teams) {
  const all = teams.flatMap(({ lead, members }) =>
    [lead, ...members].flatMap((row) =>
      isAway(row)
        ? []
        : (row.now.asks ?? []).map((ask) => ({
            key: `${row.opened.id}/${ask.id}`,
            row,
            ask,
            from: [row.at?.label, `${project(row.opened.cwd)}${row === lead ? "" : " ↳ member"}`]
              .filter(Boolean)
              .join(" · "),
          })),
    ),
  );
  return all.toSorted((a, b) => (a.ask.at_ms ?? Infinity) - (b.ask.at_ms ?? Infinity));
}

/** The fullest usage window of that account, as `work 41%`; else its tier. */
export function useText(row, overview) {
  const name = accountOf(row);
  const account = overview?.accounts?.find((one) => one.name === name);
  const used = (account?.windows ?? []).map((win) => Number(win.pct)).filter(Number.isFinite);
  if (used.length > 0) return `${name} ${Math.round(Math.max(...used))}%`;
  return [name, row.opened.tier].filter(Boolean).join(" · ");
}

function stateOfTeam({ lead, members }) {
  return members.some((row) => row.now.state === "waiting") ? "waiting" : lead.now.state;
}

/** What a team that has no place yet waits for. */
const queueText = (before) =>
  before > 0
    ? `starts when there is room, after ${before} other ${before === 1 ? "team" : "teams"}`
    : "starts when there is room";

/** The inside of a team's card. */
export function cardBody(team, overview, now) {
  const { lead, members } = team;
  const { opened } = lead;
  const state = stateOfTeam(team);
  const [symbol, word] = STATES[state] ?? ["·", state];
  // The item in hand with its latest status, else the first line of what it last said, else how it was asked for.
  const inHand = [lead.now.item, lead.now.item && lead.now.status].filter(Boolean).join(": ");
  const does = [inHand, lead.now.last, lead.now.title].find(Boolean) || "no message yet";
  const instead = { failed: lead.now.fault?.what, waiting: "waiting on you", queued: queueText(lead.now.before) };
  const doing = instead[state] ?? does;
  const away = isAway(lead);
  const facts = [
    away ? `as it was ${agoText(lead.at.seen_ms, now)}` : "",
    state === "idle" && lead.now.open > 0 ? `stopped with ${lead.now.open} open` : "",
    countText(lead.now),
    members.length > 0 ? `${members.length} ${members.length === 1 ? "member" : "members"}` : "",
    opened.harness,
    !away && lead.now.at_ms ? agoText(lead.now.at_ms, now) : "",
  ].filter(Boolean);
  const mark = el("span", { class: `sym ${state}`, text: `${symbol} ` });
  const name = el("span", { class: "name" }, mark, text(project(opened.cwd)));
  const { title } = lead.now;
  return [
    el("span", { class: "card-head" }, name, el("span", { class: "plan", text: useText(lead, overview) })),
    title && title !== doing ? el("span", { class: "asked-for", title, text: title }) : null,
    el("span", { class: "doing" }, el("span", { class: "sr", text: `${word}: ` }), text(doing)),
    el("span", { class: "card-foot", text: `${lead.at?.label ?? opened.machine} · ${facts.join(" · ")}` }),
  ].filter(Boolean);
}

// As `model::disk::Room` says it: what is free is never said to be more.
const wholeGb = (free) => Math.floor(free / 2 ** 30);
const freeOf = ({ free, total }) => `${wholeGb(free)} of ${Math.round(total / 2 ** 30)} GB free`;

/** A graphics card, and what is free on it where it has a memory of its own. */
const cardText = ({ name, memory }) => (memory ? `${name} with ${freeOf(memory)}` : name);

/** What a machine has room for, in words; what is not known is left out. */
export function roomText({ load, cores, memory, disk, gpus = [], room } = {}) {
  return [
    load === null || load === undefined ? "" : `load ${load < 10 ? load.toFixed(1) : Math.round(load)}`,
    cores ? `${cores} cores` : "",
    memory ? `memory ${freeOf(memory)}` : "",
    disk ? `disk ${wholeGb(disk.free)} GB free` : "",
    ...gpus.map(cardText),
    Number.isSafeInteger(room) ? `room for ${room || "no"} more ${room === 1 ? "team" : "teams"}` : "",
  ]
    .filter(Boolean)
    .join(", ");
}

/** One machine in a line: whether it is reached, its room, or since when it is not and what waits there. */
export function machineBody(one, api, now) {
  const waiting = (one.is?.teams ?? []).reduce((count, row) => count + (row.now.asks?.length ?? 0), 0);
  const says = one.up
    ? [roomText(one.is ?? {}), (one.is?.api ?? api) < api ? `needs an update (it runs ${one.is.version})` : ""]
    : [
        one.seen_ms ? `last seen ${agoText(one.seen_ms, now)}` : "not reached yet",
        waiting > 0 ? `${waiting} ${waiting === 1 ? "question waits" : "questions wait"} there` : "",
      ];
  const said = says.filter(Boolean).join(" · ");
  return [
    el("span", { class: `sym ${one.up ? "idle" : "closed"}`, text: one.up ? "● " : "○ " }),
    el("b", { text: one.label }),
    el("span", { class: "sr", text: one.up ? " reached" : " not reached" }),
    el("span", { class: "muted", text: ` ${said || "reading…"}` }),
  ];
}

/** In place of a machine's name: the daemon takes the one with the most room (link/start.rs). */
const ANY = "any";

/** The new-session form. The same intent keeps its ids, so a repeat after a lost reply opens one session. */
function sessionForm(actions, machines, most) {
  const draft = { id: "", sayId: "" };
  const fresh = () => {
    draft.id = newId();
    draft.sayId = newId();
  };
  fresh();
  const folder = input("", { placeholder: "/path/to/project", list: "folders", autocomplete: "off", required: true });
  const folders = el("datalist", { id: "folders" });
  const reached = machines().filter((one) => one.up);
  const roomiest = reached.find((one) => one.id === most());
  const named = (one) => [one.label, roomText(one.is ?? {})].filter(Boolean).join(": ");
  // This machine has no name of its own in a path: it is asked directly.
  const places = reached.map((one) => [one.me ? "" : one.id, named(one)]);
  if (roomiest && reached.length > 1) places.unshift([ANY, `most room, now ${roomiest.label}`]);
  const where = select(places, places[0]?.[0] ?? "");
  const apiAt = (machine) => (machine ? actions.api.at(machine) : actions.api);
  const harness = select([["", "default"]], "");
  const words = el("textarea", {
    rows: 3,
    "aria-label": "What should the team do?",
    placeholder: "What should the team do?",
  });
  const { node: note, say } = statusLine();
  const start = button("Start", null, "primary");
  start.type = "submit";
  folder.addEventListener("input", fresh);
  harness.addEventListener("change", fresh);
  where.addEventListener("change", () => {
    fresh();
    offer();
  });

  async function submit(event) {
    event.preventDefault();
    const project = folder.value.trim();
    if (!project) {
      say("Name the folder to work in.", true);
      return;
    }
    start.disabled = true;
    say("starting… (a project that is not there yet is cloned first)");
    try {
      const asked = { id: draft.id, ground: { is: "known", project }, at: where.value, ...(harness.value && { harness: harness.value }) };
      const { at, note: told } = await actions.api.post("/start", asked);
      const prompt = words.value.trim();
      if (prompt) {
        const what = { do: "say", content: [{ kind: "text", text: prompt }] };
        await sendOrder(apiAt(at?.id), draft.id, what, draft.sayId);
      }
      const { id } = draft;
      words.value = "";
      say("");
      fresh();
      const open = () => actions.open("session", at ? `${at.id}/${id}` : id);
      // What is only here and did not go with the project has to be read before the page changes.
      if (told) note.replaceChildren(el("span", { text: `${told} ` }), button("Open the session", open));
      else await open();
    } catch (error) {
      say(error.message, true);
    }
    start.disabled = false;
  }

  /** The folders of the machine that was chosen, then those of the others, and its harnesses. */
  async function offer() {
    const there = where.value;
    const isChosen = (one) => (one.me ? "" : one.id) === there;
    const all = machines().toSorted((a, b) => Number(isChosen(b)) - Number(isChosen(a)));
    const cwds = new Set(all.flatMap((one) => (one.is?.teams ?? []).map((row) => row.opened.cwd)));
    folders.replaceChildren(...[...cwds].map((cwd) => el("option", { value: cwd })));
    try {
      const { harnesses = [] } = await apiAt(there === ANY ? "" : there).get("/harnesses");
      // Another machine was chosen while this one answered.
      if (where.value !== there) return;
      const options = harnesses.map((one) => {
        const fault = one.state?.fault;
        const option = el("option", { value: one.id, text: fault ? `${one.id}: ${fault.what}` : one.id });
        if (fault) option.setAttribute("disabled", "");
        return option;
      });
      harness.replaceChildren(el("option", { value: "", text: "default" }), ...options);
      harness.value = "";
    } catch (error) {
      say(error.message, true);
    }
  }
  offer();

  return el(
    "form",
    { class: "form new-session", on: { submit } },
    reached.length > 1 ? labelled("Machine", where) : null,
    labelled("Folder", folder),
    folders,
    labelled("Harness", harness),
    words,
    el("div", { class: "actions" }, start),
    note,
  );
}

/** A fold that makes the form when it is first opened. `machines()` are those of the deck, `most()` the one with room. */
function newSession(actions, machines, most) {
  const node = el("details", { class: "fold start" }, el("summary", { text: "+ New session" }));
  let form = null;
  node.addEventListener("toggle", () => {
    if (!node.open) return;
    if (!form) {
      form = sessionForm(actions, machines, most);
      node.append(form);
    }
    form.querySelector?.("input")?.focus();
  });
  return node;
}

/** The deck, kept between redraws: a form half filled in stays as it is. */
export function createDeck(actions) {
  const cards = new Map();
  const teamNodes = new Map();
  const assumedNodes = new Map();
  const seqs = new Map();
  const apiOf = (row) => (row.at ? actions.api.at(row.at.id) : actions.api);
  const answerers = new Map();
  /** Answers go to the machine that asked; each keeps its own, so that a repeat is known as one. */
  function answer(row, ask, value) {
    const key = row.at?.id ?? "";
    if (!answerers.has(key)) {
      const api = apiOf(row);
      const find = (session, id) => answeredBy(session, id, { after: seqs.get(session), base: api.base });
      answerers.set(key, createAnswerer(api, find));
    }
    return answerers.get(key)(row.opened.id, ask, value);
  }
  const banner = el("p", { class: "notice error", role: "status", hidden: true });
  const asks = el("div", { class: "asks" });
  const noAsks = el("p", { class: "empty", text: "Nothing waits for you." });
  const list = el("div", { class: "cards teams" });
  const noTeams = el("p", { class: "empty", text: "No session yet." });
  const ended = el("div", { class: "cards teams" });
  const endedSummary = el("summary", { text: "ended" });
  const endedFold = el("details", { class: "fold", hidden: true }, endedSummary, ended);
  const alert = el("p", { class: "sr", role: "alert" });
  const machines = el("ul", { class: "machines", "aria-label": "Machines" });
  const starter = newSession(
    actions,
    () => last?.machines?.machines ?? [],
    () => last?.machines?.most_room,
  );
  const node = el(
    "div",
    { class: "deck" },
    banner,
    el("h2", { text: "Asks" }),
    noAsks,
    asks,
    el("h2", { text: "Teams" }),
    machines,
    starter,
    noTeams,
    list,
    endedFold,
    alert,
  );
  let timer = null;
  let last = null;
  /** What each harness can do; read once, when the first question shows. */
  let harnesses = null;

  /** A question its harness takes only in its own window gets no buttons here. */
  async function readHarnesses() {
    if (harnesses || !actions.api) return;
    harnesses = new Map();
    try {
      const reply = await actions.api.get("/harnesses");
      const offered = reply.harnesses ?? [];
      for (const one of offered) harnesses.set(one.id, one.can);
      // Cards made before this was known are made again.
      for (const [key, card] of cards) {
        if (harnesses.get(card.harness)?.asks !== "only_there") continue;
        card.node.remove();
        cards.delete(key);
      }
      if (last) paintAsks(teamsOf(rowsOf(last.machines)), rightNow());
    } catch {
      // Asked again with the next question; the daemon refuses what a harness cannot take.
      harnesses = null;
    }
  }

  function paintAsks(teams, now) {
    const open = inbox(teams);
    if (open.length > 0) readHarnesses();
    const keys = new Set(open.map((one) => one.key));
    for (const [key, card] of cards) {
      if (keys.has(key)) continue;
      card.node.remove();
      cards.delete(key);
    }
    for (const { key, row, ask, from } of open) {
      const held = cards.get(key);
      if (held) {
        held.tick(now);
        continue;
      }
      const ctx = { ...ctxOf(row), goAsk: () => {} };
      const elsewhere = harnesses?.get(row.opened.harness)?.asks === "only_there";
      const beside = el("a", { class: "link", href: sessionHash(row.opened.id, row.at?.id), text: "open the team →" });
      const card = askCard(ask, { ctx, from, now, elsewhere, beside, answer: (value) => answer(row, ask, value) });
      card.harness = row.opened.harness;
      cards.set(key, card);
      asks.append(card.node);
      alert.textContent = `Question from ${from}: ${ask.title}`;
    }
    const sorted = open.map(({ key }) => cards.get(key).node);
    inOrder(asks, sorted);
    noAsks.hidden = open.length > 0;
  }

  const ctxOf = (row) => ({
    session: row.opened.id,
    at: row.at?.id,
    api: apiOf(row),
    copy: (words) => navigator.clipboard?.writeText(words),
  });

  /** What each team chose without you, kept across redraws so a form half changed stays as it is. */
  function paintAssumed(team) {
    const { id } = team.lead.opened;
    const card = teamNodes.get(id);
    const present = new Set();
    const assumed = team.lead.now.assumed ?? [];
    for (const entry of assumed) {
      const key = `${id}/${entry.ask.id}`;
      present.add(key);
      if (assumedNodes.has(key)) continue;
      const row = assumedRow(entry, { ctx: ctxOf(team.lead), answer: (ask, value) => answer(team.lead, ask, value) });
      assumedNodes.set(key, row);
      card.append(row);
    }
    for (const [key, row] of assumedNodes) {
      if (!key.startsWith(`${id}/`) || present.has(key)) continue;
      row.remove();
      assumedNodes.delete(key);
    }
  }

  function paintTeams(teams, overview, now) {
    const kept = new Set();
    for (const team of teams) {
      const { id } = team.lead.opened;
      const home = team.lead.now.state === "closed" ? ended : list;
      kept.add(id);
      let card = teamNodes.get(id);
      if (!card) {
        // A card with forms under it cannot itself be a link.
        const href = sessionHash(id, team.lead.at?.id);
        card = el("div", { class: "card team" }, el("a", { class: "team-main", href }));
        teamNodes.set(id, card);
      }
      if (card.parentNode !== home) home.append(card);
      card.classList.toggle("away", isAway(team.lead));
      card.firstElementChild.replaceChildren(...cardBody(team, overview, now));
      paintAssumed(team);
    }
    for (const [id, card] of teamNodes) {
      if (kept.has(id)) continue;
      card.remove();
      teamNodes.delete(id);
      for (const key of assumedNodes.keys()) if (key.startsWith(`${id}/`)) assumedNodes.delete(key);
    }
    const closed = teams.filter((team) => team.lead.now.state === "closed").length;
    noTeams.hidden = teams.length > closed;
    endedFold.hidden = closed === 0;
    endedSummary.textContent = `${closed} ended`;
  }

  /** While the daemon does not answer, everything shown is as old as the last read. */
  function paintBanner() {
    const { lost, failure, machinesAt } = last;
    const down = Boolean(lost) || Boolean(failure);
    banner.hidden = !down;
    node.classList?.toggle("stale", down);
    if (!down) {
      clearInterval(timer);
      timer = null;
      return;
    }
    const retry = lost ? ` retrying in ${lengthText(Math.max(0, lost.until - Date.now()))}.` : "";
    const age = machinesAt ? ` Shown as read ${agoText(machinesAt)}.` : "";
    banner.textContent = `⚠ Not connected.${retry}${age}`;
    timer ??= setInterval(paintBanner, 1000);
  }

  return {
    node,
    update(data, now = rightNow()) {
      last = data;
      const rows = rowsOf(data.machines);
      const all = data.machines?.machines ?? [];
      machines.replaceChildren(...all.map((one) => el("li", {}, ...machineBody(one, data.machines.api, now))));
      for (const row of rows) seqs.set(row.opened.id, row.now.seq);
      const teams = teamsOf(rows);
      paintAsks(teams, now);
      paintTeams(teams, data.overview, now);
      paintBanner();
    },
    stop() {
      clearInterval(timer);
      timer = null;
    },
  };
}
