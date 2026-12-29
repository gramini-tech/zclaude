// One team: its history from the end, the turn as it runs, its questions after
// the last line, and the box to steer, stop and rewind it. What it is doing is
// the daemon's to say (`GET sessions/{id}`), asked again when an event may have
// changed it; the history is read from a cursor, its last stretch first. While
// the line is down, nothing is shown as current.

import { backoff, enc, followStream, readStretch, sendOrder, sessionHash, sessionNamed } from "../api.js";
import { button, el, inOrder } from "../dom.js";
import { agoText, lengthText, rightNow } from "../format.js";
import { rowsOf } from "../state.js";
import { createReading } from "../reading.js";
import { answeredBy, askCard, assumedRow, createAnswerer } from "../asks.js";
import { createComposer, createSettings } from "./composer.js";
import { countText, createListPanel } from "./list-panel.js";
import { createLog, STRETCH } from "./team-log.js";

export const STATES = {
  working: ["⠸", "working"],
  queued: ["…", "waits for room"],
  waiting: ["?", "waiting for you"],
  failed: ["!", "failed"],
  stopped: ["■", "stopped"],
  idle: ["✔", "idle"],
  closed: ["×", "ended"],
};

/** What the daemon said of a session is asked for again after one of these, once this many ms have passed without another. */
const MOVES = new Set([
  ...["said", "asked", "answered", "ended", "rewound", "closed"],
  ...["set", "told", "listed", "folding", "window"],
]);
const SETTLE_MS = 120;

/** The account a team works on: the one that answered it last, else the one it was started on. */
export const accountOf = (row) => row?.account ?? row?.opened.profile;

export const project = (cwd) =>
  String(cwd ?? "")
    .split("/")
    .findLast(Boolean) ?? "?";

/** `called` is the session's id, after its machine's when that is another one. */
function createTeam(called, actions, draft) {
  const { at, id } = sessionNamed(called);
  const api = at ? actions.api.at(at) : actions.api;
  const reading = createReading();
  const copy = (words) => navigator.clipboard?.writeText(words);
  const cards = new Map();
  const ctx = { session: id, at, api, copy, goAsk: (ask) => log.show(cards.get(`${id}/${ask}`)?.node) };
  let can = null;
  let members = [];
  let row = null;
  /** What the daemon said of this session last: what it does, its options and whether its worker is alive. */
  let shown = null;
  /** The session this one went on as, when the list says so. */
  let movedTo = null;
  /** `null` until the first connection; then when the next attempt is, or 0 while connected. */
  let retryAt = null;
  let lastBeat = 0;
  let caughtUp = false;
  let missing = "";
  /** The number of the event before the first one held: 0 when the history is held from its start. */
  let first = 0;

  const answerer = createAnswerer(api, (session, ask) => {
    const held = session === id ? reading.answerTo(ask) : null;
    const seq = session === id ? reading.seq : (members.find((team) => team.opened.id === session)?.now.seq ?? 0);
    return held ?? answeredBy(session, ask, { after: seq, base: api.base });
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
    earlier,
    hasEarlier: () => first > 0,
  };

  const asks = el("div", { class: "asks" });
  const log = createLog({ ctx, reading, hooks, foot: asks });
  const composer = createComposer({ api, session: id, reading, draft, hooks });
  const settings = createSettings({ api, session: id });
  const list = createListPanel({ api, id });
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
    const [open] = asks.children;
    if (open) log.show(open);
    else log.toEnd();
    jump.hidden = true;
  });
  jump.classList.add("jump");
  jump.hidden = true;
  log.node.addEventListener("scroll", () => {
    if (log.atEnd()) jump.hidden = true;
  });
  const assumed = el("div", { class: "assumed" });
  const alert = el("p", { class: "sr", role: "alert" });
  const back = el("a", { class: "link", href: "#sessions", text: "← Sessions" });
  const node = el(
    "section",
    { class: "team-page" },
    el("header", { class: "head" }, back, title, state, facts, used),
    pills,
    settings.node,
    list.node,
    banner,
    loading,
    log.node,
    jump,
    working,
    assumed,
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
    const own = (view.asks ?? []).map((ask) => ({ session: id, ask, from: "" }));
    const theirs = members.flatMap((team) =>
      (team.now.asks ?? []).map((ask) => ({ session: team.opened.id, ask, from: `↳ ${team.now.title || "member"}` })),
    );
    return [...own, ...theirs].toSorted((a, b) => (a.ask.at_ms ?? Infinity) - (b.ask.at_ms ?? Infinity));
  }

  let isAnswered = false;
  function paintAsks(view) {
    const open = openAsks(view);
    const keys = new Set(open.map(({ session, ask }) => `${session}/${ask.id}`));
    for (const [key, card] of cards) {
      if (keys.has(key) || card.closedAt) continue;
      const done = reading.answerTo(key.slice(key.indexOf("/") + 1));
      // The log tells the answer in the same place: the card goes. A member's is told in its own log.
      if (done) {
        card.forget();
        card.node.remove();
        cards.delete(key);
        continue;
      }
      card.closedAt = Date.now();
      card.close("This question is closed.");
    }
    // Who answered the last question goes on with the team.
    if (isAnswered && open.length === 0) {
      isAnswered = false;
      log.toEnd();
      composer.box.focus();
    }
    const isAtEnd = log.atEnd();
    let fresh = null;
    for (const { session, ask, from } of open) {
      const key = `${session}/${ask.id}`;
      if (cards.has(key)) continue;
      const card = askCard(ask, {
        ctx: { ...ctx, session },
        from,
        elsewhere: can?.asks === "only_there",
        answer: async (value) => {
          const done = await answerer(session, ask, value);
          isAnswered ||= done.ok;
          return done;
        },
      });
      cards.set(key, card);
      asks.append(card.node);
      fresh ??= card.node;
      alert.textContent = `Question: ${ask.title}`;
    }
    const sorted = open.map(({ session, ask }) => cards.get(`${session}/${ask.id}`).node);
    inOrder(asks, sorted);
    // Who reads the end is shown the question from its first line; who reads elsewhere is told of it.
    if (fresh && isAtEnd) log.show(fresh);
    else if (fresh) jump.hidden = false;
    jump.textContent = open.length > 0 ? "↓ the question" : "↓ newest";
  }

  /** What was chosen without you, each open to be changed. */
  const assumedRows = new Map();
  function paintAssumed(view) {
    const list = view.assumed ?? [];
    const keys = new Set(list.map(({ ask }) => ask.id));
    for (const [key, found] of assumedRows) {
      if (keys.has(key)) continue;
      found.remove();
      assumedRows.delete(key);
    }
    for (const entry of list) {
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
    const life = Math.max(lastBeat, view.at_ms ?? 0);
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

  /** What the session is doing, as the daemon said last. A stop is the log's to tell. */
  function current() {
    const now = shown?.now ?? row?.now ?? {};
    return now.state === "idle" && reading.isStopped() ? { ...now, state: "stopped" } : now;
  }

  function paintHead(view) {
    const [symbol, word] = STATES[view.state] ?? ["…", "reading"];
    const down = retryAt !== null && retryAt > 0;
    state.className = `pill state ${down ? "unknown" : view.state}`;
    state.textContent = down ? `⚠ was ${word}` : `${symbol} ${word}`;
    const opened = shown?.opened ?? row?.opened;
    if (!opened) return;
    title.textContent = view.title || "New session";
    facts.textContent = [
      project(opened.cwd),
      row?.at?.label ?? opened.machine,
      opened.image && "in a box",
      opened.harness,
      accountOf(row ?? shown),
      opened.tier,
      countText(view),
    ]
      .filter(Boolean)
      .join(" · ");
  }

  function paintMembers() {
    const root = shown?.opened?.root;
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
    const time = rightNow() - last.at_ms;
    const since = time < 1000 ? "" : ` · ${lengthText(time)}`;
    working.textContent = `⠸ ${reading.running().join(", ") || "thinking"}${since}`;
  }

  let painted = "";
  /** How often the daemon was heard on this session: the forms are drawn again only then. */
  let heard = 0;
  function paint() {
    const view = current();
    paintHead(view);
    paintWorking(view);
    connection(view);
    const blocking = (view.asks ?? []).some((ask) => (ask.stops ?? "all") === "all");
    composer.update({ state: view.state, can, blocking });
    // The rest changes only with what the daemon says: the tick leaves forms alone.
    const stamp = `${heard}:${members.map((team) => team.now.seq).join(",")}:${movedTo?.opened.id ?? ""}`;
    if (stamp === painted) return;
    painted = stamp;
    settings.update(shown?.options);
    list.update(view);
    paintMembers();
    paintAsks(view);
    paintAssumed(view);
  }

  /** The events that came, drawn together. */
  let pending = [];
  let scheduled = 0;
  function flush() {
    clearTimeout(scheduled);
    scheduled = 0;
    const fresh = pending.filter((event) => reading.add(event));
    pending = [];
    if (fresh.length === 0) return;
    const { added, gone } = log.append(fresh);
    if (gone > 0) {
      first = gone;
      reading.forget(gone);
      log.hasEarlier(true);
    }
    if (caughtUp && !log.atEnd() && added > 0) jump.hidden = false;
    if (caughtUp && fresh.some((event) => MOVES.has(event.event))) refresh();
    if (fresh.some((event) => event.event === "listed")) list.changed();
    if (!caughtUp && reading.seq >= shown.now.seq) arrived();
    paintWorking(current());
  }

  function arrived() {
    caughtUp = true;
    loading.hidden = true;
    log.announce();
    const [open] = asks.children;
    if (open) {
      log.show(open);
      open.focus({ preventScroll: true });
    } else log.toEnd();
  }

  /** Read the daemon's word on this session again, once for a burst of events. */
  let settling = 0;
  function refresh() {
    settling ||= setTimeout(async () => {
      settling = 0;
      try {
        const next = await api.get(`/sessions/${enc(id)}`);
        // An answer that was overtaken by a later one says nothing new.
        if (!isLeft && (next.now?.seq ?? 0) >= (shown.now?.seq ?? 0)) hear(next);
      } catch {
        // The stream says what is wrong, and what is shown stays as old as it is.
      }
    }, SETTLE_MS);
  }

  function hear(next) {
    shown = next;
    can = next.can ?? null;
    ctx.cwd = next.opened?.cwd;
    heard += 1;
    paint();
  }

  /** The stretch before what is shown; answers whether there was one. */
  let isReading = false;
  async function earlier() {
    if (isReading || first === 0) return false;
    isReading = true;
    try {
      const after = Math.max(0, first - STRETCH);
      const events = await readStretch({ base: api.base, path: `/sessions/${enc(id)}/events`, after, upto: first });
      reading.before(events);
      log.prepend(events);
      first = after;
      log.hasEarlier(first > 0);
      return true;
    } catch (error) {
      missing = error.message;
      paint();
      return false;
    } finally {
      isReading = false;
    }
  }

  function over(status) {
    loading.hidden = true;
    missing =
      status === 404
        ? `There is no such session on ${at ? "that" : "this"} machine.`
        : "This page's session has ended: open it again with `cdeck open`.";
    paint();
  }

  let stream = null;
  let retry = 0;
  let isLeft = false;
  const waits = backoff();
  /** What the session is doing, then its history from the last stretch on. */
  async function begin() {
    try {
      const next = await api.get(`/sessions/${enc(id)}`);
      if (isLeft) return;
      hear(next);
    } catch (error) {
      if (isLeft) return;
      if (error.status !== 0 && error.status < 500 && error.status !== 429) {
        over(error.status);
        return;
      }
      const wait = waits.next();
      retryAt = Date.now() + wait;
      retry = setTimeout(begin, wait);
      paint();
      return;
    }
    first = Math.max(0, (shown.now?.seq ?? 0) - STRETCH);
    log.hasEarlier(first > 0);
    stream = followStream({
      base: api.base,
      path: `/sessions/${enc(id)}/events`,
      query: () => ({ after: Math.max(first, reading.seq, pending.at(-1)?.seq ?? 0) }),
      onEvent: (event) => {
        pending.push(event);
        scheduled ||= setTimeout(flush, 30);
      },
      onLive: (delta) => {
        flush();
        log.live(delta);
      },
      onBeat: () => {
        lastBeat = Date.now();
      },
      onOpen: () => {
        // Back after a cut: what happened meanwhile may have left no event.
        if (retryAt > 0) refresh();
        retryAt = 0;
        lastBeat = Date.now();
        composer.drain();
        paint();
      },
      onRetry: (wait) => {
        retryAt = Date.now() + wait;
        paint();
      },
      onEnd: over,
    });
  }
  begin();

  const ticker = setInterval(() => {
    const view = current();
    paintWorking(view);
    connection(view);
    for (const [key, card] of cards) {
      if (card.closedAt && Date.now() - card.closedAt > 8000) {
        card.node.remove();
        cards.delete(key);
      } else card.tick(rightNow());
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
      // A worker that starts or dies leaves no event.
      if (row && caughtUp && (row.live !== shown.live || row.now.state !== shown.now.state)) refresh();
      paint();
    },
    stop() {
      isLeft = true;
      stream?.stop();
      list.stop();
      clearInterval(ticker);
      for (const timer of [scheduled, settling, retry]) clearTimeout(timer);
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
        if (!drafts.has(data.name)) drafts.set(data.name, { words: "", queue: [], files: [] });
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
