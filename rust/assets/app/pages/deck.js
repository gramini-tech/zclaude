// The deck for this machine: every open question, the longest wait first and
// answerable where it stands, then one card per team, then a way to start one.
// Read from `GET sessions`, whose `teams` are worked out from each log.

import { enc, newId, sendOrder } from "../api.js";
import { button, el, inOrder, input, labelled, select, text } from "../dom.js";
import { agoText, lengthText } from "../format.js";
import { answeredBy, askCard, assumedRow, createAnswerer } from "../asks.js";
import { project, STATES } from "./session.js";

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

/** Every open ask of every team, the longest wait first: each says (`at_ms`) since when it waits. */
export function inbox(teams) {
  const all = teams.flatMap(({ lead, members }) =>
    [lead, ...members].flatMap((row) =>
      (row.now.asks ?? []).map((ask) => ({
        key: `${row.opened.id}/${ask.id}`,
        row,
        ask,
        from: `${project(row.opened.cwd)}${row === lead ? "" : " ↳ member"}`,
      })),
    ),
  );
  return all.toSorted((a, b) => (a.ask.at_ms ?? Infinity) - (b.ask.at_ms ?? Infinity));
}

/** The fullest usage window of the account a team runs on, as `work 41%`; else its tier. */
export function useText(opened, overview) {
  const account = overview?.accounts?.find((one) => one.name === opened.profile);
  const used = (account?.windows ?? []).map((win) => Number(win.pct)).filter(Number.isFinite);
  if (used.length > 0) return `${opened.profile} ${Math.round(Math.max(...used))}%`;
  return [opened.profile, opened.tier].filter(Boolean).join(" · ");
}

function stateOfTeam({ lead, members }) {
  return members.some((row) => row.now.state === "waiting") ? "waiting" : lead.now.state;
}

/** The inside of a team's card. */
export function cardBody(team, overview, now) {
  const { lead, members } = team;
  const { opened } = lead;
  const state = stateOfTeam(team);
  const [symbol, word] = STATES[state] ?? ["·", state];
  const total = (lead.now.open ?? 0) + (lead.now.closed ?? 0);
  // The item in hand, else the first line of what it last said, else how it was asked for.
  let doing = [lead.now.item, lead.now.last, lead.now.title].find(Boolean) || "no message yet";
  if (state === "failed") doing = lead.now.fault?.what ?? doing;
  else if (state === "waiting") doing = "waiting on you";
  const facts = [
    total > 0 ? `${lead.now.closed}/${total} done` : "",
    members.length > 0 ? `${members.length} ${members.length === 1 ? "member" : "members"}` : "",
    opened.harness,
    lead.now.at_ms ? agoText(lead.now.at_ms, now) : "",
  ].filter(Boolean);
  const mark = el("span", { class: `sym ${state}`, text: `${symbol} ` });
  const name = el("span", { class: "name" }, mark, text(project(opened.cwd)));
  const { title } = lead.now;
  return [
    el("span", { class: "card-head" }, name, el("span", { class: "plan", text: useText(opened, overview) })),
    title && title !== doing ? el("span", { class: "asked-for", title, text: title }) : null,
    el("span", { class: "doing" }, el("span", { class: "sr", text: `${word}: ` }), text(doing)),
    el("span", { class: "card-foot", text: `${opened.machine} · ${facts.join(" · ")}` }),
  ].filter(Boolean);
}

/** The new-session form. The same intent keeps its ids, so a repeat after a lost reply opens one session. */
function sessionForm(actions, cwds) {
  const draft = { id: "", sayId: "" };
  const fresh = () => {
    draft.id = newId();
    draft.sayId = newId();
  };
  fresh();
  const folder = input("", { placeholder: "/path/to/project", list: "folders", autocomplete: "off", required: true });
  const known = cwds.map((cwd) => el("option", { value: cwd }));
  const folders = el("datalist", { id: "folders" }, ...known);
  const harness = select([["", "default"]], "");
  const words = el("textarea", {
    rows: 3,
    "aria-label": "What should the team do?",
    placeholder: "What should the team do?",
  });
  const note = el("p", { class: "refused", role: "status" });
  const start = button("Start", null, "primary");
  start.type = "submit";
  folder.addEventListener("input", fresh);
  harness.addEventListener("change", fresh);

  async function submit(event) {
    event.preventDefault();
    const cwd = folder.value.trim();
    if (!cwd) {
      note.textContent = "Name the folder to work in.";
      return;
    }
    start.disabled = true;
    note.textContent = "starting…";
    try {
      await actions.api.post("/sessions", { id: draft.id, cwd, ...(harness.value && { harness: harness.value }) });
      const prompt = words.value.trim();
      if (prompt) {
        const what = { do: "say", content: [{ kind: "text", text: prompt }] };
        await sendOrder(actions.api, draft.id, what, draft.sayId);
      }
      const { id } = draft;
      words.value = "";
      note.textContent = "";
      fresh();
      await actions.open("session", id);
    } catch (error) {
      note.textContent = error.message;
    }
    start.disabled = false;
  }

  async function offer() {
    try {
      const { harnesses = [] } = await actions.api.get("/harnesses");
      const options = harnesses.map((one) => {
        const fault = one.state?.fault;
        const option = el("option", { value: one.id, text: fault ? `${one.id}: ${fault.what}` : one.id });
        if (fault) option.setAttribute("disabled", "");
        return option;
      });
      harness.replaceChildren(el("option", { value: "", text: "default" }), ...options);
      harness.value = "";
    } catch (error) {
      note.textContent = error.message;
    }
  }
  offer();

  return el(
    "form",
    { class: "form new-session", on: { submit } },
    labelled("Folder", folder),
    folders,
    labelled("Harness", harness),
    words,
    el("div", { class: "actions" }, start),
    note,
  );
}

/** A fold that makes the form when it is first opened. `cwds()` are the folders teams already work in. */
function newSession(actions, cwds) {
  const node = el("details", { class: "fold start" }, el("summary", { text: "+ New session" }));
  let form = null;
  node.addEventListener("toggle", () => {
    if (!node.open) return;
    if (!form) {
      form = sessionForm(actions, cwds());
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
  const answerer = createAnswerer(actions.api, (session, ask) =>
    answeredBy(session, ask, { after: seqs.get(session) }),
  );
  const banner = el("p", { class: "notice error", role: "status", hidden: true });
  const asks = el("div", { class: "asks" });
  const noAsks = el("p", { class: "empty", text: "Nothing waits for you." });
  const list = el("div", { class: "cards teams" });
  const noTeams = el("p", { class: "empty", text: "No session yet." });
  const ended = el("div", { class: "cards teams" });
  const endedSummary = el("summary", { text: "ended" });
  const endedFold = el("details", { class: "fold", hidden: true }, endedSummary, ended);
  const alert = el("p", { class: "sr", role: "alert" });
  const folders = () => {
    const rows = last?.sessions?.teams ?? [];
    return [...new Set(rows.map((row) => row.opened.cwd))];
  };
  const starter = newSession(actions, folders);
  const node = el(
    "div",
    { class: "deck" },
    banner,
    el("h2", { text: "Asks" }),
    noAsks,
    asks,
    el("h2", { text: "Teams" }),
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
      if (last) paintAsks(teamsOf(last.sessions?.teams), Date.now());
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
      const ctx = { ...ctxOf(row.opened.id), goAsk: () => {} };
      const elsewhere = harnesses?.get(row.opened.harness)?.asks === "only_there";
      const card = askCard(ask, { ctx, from, now, elsewhere, answer: (value) => answerer(row.opened.id, ask, value) });
      card.harness = row.opened.harness;
      card.node.append(el("a", { class: "link", href: `#session/${enc(row.opened.id)}`, text: "open the team →" }));
      cards.set(key, card);
      asks.append(card.node);
      alert.textContent = `Question from ${from}: ${ask.title}`;
    }
    const sorted = open.map(({ key }) => cards.get(key).node);
    inOrder(asks, sorted);
    noAsks.hidden = open.length > 0;
  }

  const ctxOf = (session) => ({
    session,
    api: actions.api,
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
      const row = assumedRow(entry, { ctx: ctxOf(id), answer: (ask, value) => answerer(id, ask, value) });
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
        card = el("div", { class: "card team" }, el("a", { class: "team-main", href: `#session/${enc(id)}` }));
        teamNodes.set(id, card);
      }
      if (card.parentNode !== home) home.append(card);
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
    const { lost, failure, sessionsAt } = last;
    const down = Boolean(lost) || Boolean(failure);
    banner.hidden = !down;
    node.classList?.toggle("stale", down);
    if (!down) {
      clearInterval(timer);
      timer = null;
      return;
    }
    const retry = lost ? ` retrying in ${lengthText(Math.max(0, lost.until - Date.now()))}.` : "";
    const age = sessionsAt ? ` Shown as read ${agoText(sessionsAt)}.` : "";
    banner.textContent = `⚠ Not connected.${retry}${age}`;
    timer ??= setInterval(paintBanner, 1000);
  }

  return {
    node,
    update(data, now = Date.now()) {
      last = data;
      const rows = data.sessions?.teams ?? [];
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
