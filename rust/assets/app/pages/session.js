// One team: its whole history, the turn as it runs, its questions, and the box
// to steer, stop and rewind it. Everything shown is worked out from the log,
// read from a cursor; while the line is down, nothing is shown as current.

import { enc, followStream, sendOrder, sessionHash, sessionNamed } from "../api.js";
import { button, el, inOrder } from "../dom.js";
import { agoText, lengthText } from "../format.js";
import { rowsOf } from "../state.js";
import { createReading } from "../reading.js";
import { answeredBy, answerText, askCard, assumedRow, authorText, createAnswerer } from "../asks.js";
import { createComposer, createSettings } from "./composer.js";
import { createLog } from "./team-log.js";

export const STATES = {
  working: ["⠸", "working"],
  queued: ["…", "waits for room"],
  waiting: ["?", "waiting for you"],
  failed: ["!", "failed"],
  stopped: ["■", "stopped"],
  idle: ["✔", "idle"],
  closed: ["×", "ended"],
};

/** A stretch without an event after which a history counts as read, and new lines are announced. */
const QUIET_MS = 600;

export const project = (cwd) =>
  String(cwd ?? "")
    .split("/")
    .findLast(Boolean) ?? "?";

/** The one open ask that plain words answer: a text question that stands in the way of everything. */
export function answeredByWords(asks) {
  const blocking = asks.filter((one) => (one.stops ?? "all") === "all");
  if (blocking.length !== 1) return null;
  const [ask] = blocking;
  if (ask.want.kind === "text") return { ask, value: (words) => words };
  const fields = ask.want.kind === "form" ? ask.want.fields : [];
  const [field] = fields;
  const takesWords = (is) => is?.kind === "text" || (is?.kind === "choice" && is.free && !is.many);
  const typed = takesWords(field?.is);
  return typed && fields.length === 1 ? { ask, value: (words) => ({ [field.key]: words }) } : null;
}

/** `called` is the session's id, after its machine's when that is another one. */
function createTeam(called, actions, draft) {
  const { at, id } = sessionNamed(called);
  const api = at ? actions.api.at(at) : actions.api;
  const reading = createReading();
  const copy = (words) => navigator.clipboard?.writeText(words);
  const cards = new Map();
  const ctx = { session: id, at, api, copy, goAsk: (ask) => cards.get(`${id}/${ask}`)?.node.focus() };
  let can = null;
  let members = [];
  let row = null;
  /** What the daemon said of this session when the page opened: its options and whether its worker is alive. */
  let shown = null;
  /** The session this one went on as, when the list says so. */
  let movedTo = null;
  /** `null` until the first connection; then when the next attempt is, or 0 while connected. */
  let retryAt = null;
  let lastBeat = 0;
  let caughtUp = false;
  let missing = "";

  const answerer = createAnswerer(api, (session, ask) => {
    const held = session === id ? reading.answerTo(ask) : null;
    return held ?? answeredBy(session, ask, { after: session === id ? reading.seq : 0, base: api.base });
  });

  const hooks = {
    canRewind: () => ["talk", "talk_and_files"].includes(can?.rewind),
    retry: () => order({ do: "say", content: [{ kind: "text", text: "Try again." }] }),
    putBack: (seq) => order({ do: "rewind", to: seq }),
    eventAt: (seq) => reading.events.find((event) => event.seq === seq),
    promptAt: (seq) => {
      const found = reading.events.find((event) => event.seq === seq && event.event === "said");
      return found?.content?.[0]?.text?.split("\n", 1)[0];
    },
    answering: () => answeredByWords(reading.view().asks),
    answer: ({ ask, value }, words) => answerer(id, ask, value(words)),
  };

  const log = createLog({ ctx, reading, hooks });
  const composer = createComposer({ api, session: id, reading, draft, hooks });
  const settings = createSettings({ api, session: id });
  const title = el("h1", { text: "reading…" });
  const state = el("span", { class: "pill state", role: "status" });
  const facts = el("span", { class: "muted small" });
  const used = el("a", { class: "link small", href: `#stats/${at ? `${enc(at)}/` : ""}${enc(id)}`, text: "usage" });
  const pills = el("div", { class: "members" });
  const wentOn = el("a", { class: "link" });
  const banner = el("p", { class: "notice error", role: "status", hidden: true });
  const loading = el("p", { class: "muted", text: "reading…" });
  const working = el("p", { class: "working", hidden: true });
  const jump = button("↓ newest", () => {
    log.toEnd();
    jump.hidden = true;
  });
  jump.classList.add("jump");
  jump.hidden = true;
  log.node.addEventListener("scroll", () => {
    if (log.atEnd()) jump.hidden = true;
  });
  const asks = el("div", { class: "asks" });
  const assumed = el("div", { class: "assumed" });
  const alert = el("p", { class: "sr", role: "alert" });
  const back = el("a", { class: "link", href: "#sessions", text: "← Sessions" });
  const node = el(
    "section",
    { class: "team-page" },
    el("header", { class: "head" }, back, title, state, facts, used),
    pills,
    settings.node,
    banner,
    loading,
    log.node,
    jump,
    working,
    el("div", { class: "dock" }, asks, assumed),
    composer.node,
    alert,
  );

  async function order(what) {
    try {
      await sendOrder(api, id, what);
    } catch (error) {
      missing = error.message;
      paint();
    }
  }

  /** The asks of this session and of its members, the longest wait first; each says since when it waits. */
  function openAsks(view) {
    const own = view.asks.map((ask) => ({ session: id, ask, from: "" }));
    const theirs = members.flatMap((team) =>
      (team.now.asks ?? []).map((ask) => ({ session: team.opened.id, ask, from: `↳ ${team.now.title || "member"}` })),
    );
    return [...own, ...theirs].toSorted((a, b) => (a.ask.at_ms ?? Infinity) - (b.ask.at_ms ?? Infinity));
  }

  function paintAsks(view) {
    const open = openAsks(view);
    const keys = new Set(open.map(({ session, ask }) => `${session}/${ask.id}`));
    for (const [key, card] of cards) {
      if (keys.has(key) || card.closedAt) continue;
      const done = reading.answerTo(key.slice(key.indexOf("/") + 1));
      card.closedAt = Date.now();
      card.close(done ? `Answered by ${authorText(done.by)}: ${answerText(card.ask, done.value)}.` : "Closed.");
    }
    for (const { session, ask, from } of open) {
      const key = `${session}/${ask.id}`;
      if (cards.has(key)) continue;
      const card = askCard(ask, {
        ctx: { ...ctx, session },
        from,
        elsewhere: can?.asks === "only_there",
        answer: (value) => answerer(session, ask, value),
      });
      card.ask = ask;
      cards.set(key, card);
      asks.append(card.node);
      alert.textContent = `Question: ${ask.title}`;
    }
    const sorted = open.map(({ session, ask }) => cards.get(`${session}/${ask.id}`).node);
    inOrder(asks, sorted);
  }

  /** What was chosen without you, each open to be changed. */
  const assumedRows = new Map();
  function paintAssumed(view) {
    const keys = new Set(view.assumed.map(({ ask }) => ask.id));
    for (const [key, found] of assumedRows) {
      if (keys.has(key)) continue;
      found.remove();
      assumedRows.delete(key);
    }
    for (const entry of view.assumed) {
      if (assumedRows.has(entry.ask.id)) continue;
      const found = assumedRow(entry, { ctx, answer: (ask, changed) => answerer(id, ask, changed) });
      assumedRows.set(entry.ask.id, found);
      assumed.append(found);
    }
  }

  /** The banner: what is wrong, else where a session that was moved went on as. */
  function bannerText(view) {
    const down = retryAt !== null && retryAt > 0;
    const gone = Boolean(movedTo);
    banner.hidden = !(down || missing || gone);
    banner.className = `notice ${down || missing ? "error" : ""}`.trim();
    if (!down && !missing && gone) {
      banner.textContent = "This session went on as ";
      wentOn.setAttribute("href", sessionHash(movedTo.opened.id, at));
      wentOn.textContent = `${project(movedTo.opened.cwd)}: ${movedTo.now.title || movedTo.opened.id}`;
      banner.append(wentOn, ".");
      return;
    }
    const life = Math.max(lastBeat, view.atMs);
    const queued = composer.queuedCount();
    const cut = row?.at && !row.at.up ? `${row.at.label} cannot be reached.` : "Not connected.";
    banner.textContent = [
      down ? `⚠ ${cut} retrying in ${Math.max(0, Math.ceil((retryAt - Date.now()) / 1000))} s` : missing,
      down && life ? `last sign of life ${agoText(life)}` : "",
      down && queued ? `${queued} queued` : "",
    ]
      .filter(Boolean)
      .join(" · ");
  }

  function connection(view) {
    node.classList.toggle("stale", retryAt !== null && retryAt > 0);
    bannerText(view);
  }

  /** The log's state, and what the daemon knows beside it: a turn whose worker is gone was interrupted, or waits to start. */
  function stateNow(view) {
    const alive = row?.live ?? shown?.live;
    const failed = row?.now.state === "failed" && row.now.seq >= reading.seq;
    const isQueued = (row ?? shown)?.now?.state === "queued";
    if (isQueued && alive === false && view.state === "working") return { ...view, state: "queued" };
    const gone = alive === false && view.state === "working" && (!row || failed);
    const fault = failed ? row.now.fault : { what: "Interrupted.", next: "Say anything to go on." };
    return gone ? { ...view, state: "failed", fault } : view;
  }

  function paintHead(view) {
    const [symbol, word] = STATES[view.state];
    const down = retryAt !== null && retryAt > 0;
    state.className = `pill state ${down ? "unknown" : view.state}`;
    state.textContent = down ? `⚠ was ${word}` : `${symbol} ${word}`;
    title.textContent = view.title || "New session";
    const { opened } = view;
    if (!opened) return;
    const count = view.open + view.closed > 0 ? `${view.closed}/${view.open + view.closed} done` : "";
    facts.textContent = [
      project(opened.cwd),
      row?.at?.label ?? opened.machine,
      opened.image && "in a box",
      opened.harness,
      opened.profile,
      opened.tier,
      count,
    ]
      .filter(Boolean)
      .join(" · ");
  }

  function paintMembers(view) {
    const root = view.opened?.root;
    const links = members.map((team) => {
      const [symbol] = STATES[team.now.state] ?? ["·"];
      const name = team.now.title || team.opened.id;
      return el("a", { class: "pill", href: sessionHash(team.opened.id, at), text: `${symbol} ${name}` });
    });
    if (root && root !== id) links.unshift(el("a", { class: "pill", href: sessionHash(root, at), text: "↑ lead" }));
    pills.replaceChildren(...links);
  }

  function paintWorking(view) {
    const last = reading.events.at(-1);
    const down = (retryAt ?? 0) > 0;
    working.hidden = down || view.state !== "working";
    if (!last || working.hidden) return;
    const time = Date.now() - last.at_ms;
    const since = time < 1000 ? "" : ` · ${lengthText(time)}`;
    working.textContent = `⠸ ${view.running.join(", ") || "thinking"}${since}`;
  }

  let paintedSeq = -1;
  function paint() {
    const view = stateNow(reading.view());
    paintHead(view);
    paintWorking(view);
    connection(view);
    composer.update({ state: view.state, can, answering: Boolean(answeredByWords(view.asks)) });
    // The rest changes only with an event or a member: the tick leaves forms alone.
    settings.update(shown?.options, view.set);
    const stamp = `${reading.seq}:${members.map((team) => team.now.seq).join(",")}:${movedTo?.opened.id ?? ""}`;
    if (stamp === paintedSeq) return;
    paintedSeq = stamp;
    paintMembers(view);
    paintAsks(view);
    paintAssumed(view);
  }

  let pending = [];
  let scheduled = 0;
  let quiet = 0;
  function flush() {
    scheduled = 0;
    const fresh = pending.filter((event) => reading.add(event));
    pending = [];
    if (fresh.length === 0) return;
    const stick = log.atEnd();
    const added = log.append(fresh);
    if (caughtUp && !stick && added > 0) jump.hidden = false;
    loading.hidden = true;
    paint();
  }

  function receive(event) {
    pending.push(event);
    scheduled ||= setTimeout(flush, 30);
    if (caughtUp) return;
    clearTimeout(quiet);
    quiet = setTimeout(arrived, QUIET_MS);
  }

  function arrived() {
    flush();
    caughtUp = true;
    loading.hidden = true;
    log.node.setAttribute("aria-live", "polite");
    log.toEnd();
    paint();
  }

  const stream = followStream({
    base: api.base,
    path: `/sessions/${enc(id)}/events`,
    query: () => ({ after: pending.at(-1)?.seq ?? reading.seq }),
    onEvent: receive,
    onLive: (delta) => {
      flush();
      log.live(delta);
    },
    onBeat: () => {
      lastBeat = Date.now();
    },
    onOpen: () => {
      retryAt = 0;
      lastBeat = Date.now();
      if (!caughtUp) quiet ||= setTimeout(arrived, QUIET_MS);
      composer.drain();
      paint();
    },
    onRetry: (wait) => {
      retryAt = Date.now() + wait;
      paint();
    },
    onEnd: (status) => {
      loading.hidden = true;
      missing =
        status === 404
          ? `There is no such session on ${at ? "that" : "this"} machine.`
          : "This page's session has ended: open it again with `cdeck open`.";
      paint();
    },
  });

  async function readCan() {
    try {
      shown = await api.get(`/sessions/${enc(id)}`);
      can = shown?.can ?? null;
      paintedSeq = -1;
      paint();
    } catch {
      // The stream says what is wrong.
    }
  }
  readCan();

  const ticker = setInterval(() => {
    const view = stateNow(reading.view());
    paintWorking(view);
    connection(view);
    for (const [key, card] of cards) {
      if (card.closedAt && Date.now() - card.closedAt > 8000) {
        card.node.remove();
        cards.delete(key);
      } else card.tick(Date.now());
    }
  }, 1000);

  setTimeout(() => composer.box.focus(), 0);

  return {
    name: called,
    node,
    update(data) {
      const teams = rowsOf(data.machines);
      row = teams.find((team) => team.opened.id === id) ?? null;
      members = teams.filter((team) => team.opened.root === id && team.opened.id !== id);
      movedTo = teams.find((team) => team.opened.moved_from === id) ?? null;
      paint();
    },
    stop() {
      stream.stop();
      clearInterval(ticker);
      clearTimeout(quiet);
      clearTimeout(scheduled);
    },
  };
}

/** The page of one session, kept while it is open. What was typed outlives it. */
export function createSessionPage(actions) {
  const drafts = new Map();
  let team = null;
  return {
    kept: true,
    render(data) {
      if (team?.name !== data.name) {
        team?.stop();
        if (!drafts.has(data.name)) drafts.set(data.name, { words: "", queue: [] });
        team = createTeam(data.name, actions, drafts.get(data.name));
      }
      team.update(data);
      return team.node;
    },
    leave() {
      team?.stop();
      team = null;
    },
  };
}
