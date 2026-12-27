// A session's log as a page shows it, from its end: earlier stretches are put above when they are
// asked for, and the oldest are let go while the newest are read. A line that later events finish (a
// call, a question) is filled in where it stands, so that scrolling and a selection survive.

import { button, el, text } from "../dom.js";
import { clock, lengthText } from "../format.js";
import { markdown } from "../markdown.js";
import { blockNode, blocksNodes, fold, unknownText } from "../blocks.js";
import { answerText, asking, authorText } from "../asks.js";

/** How near the end counts as being there, in pixels. */
const AT_END = 40;
/** How near the beginning asks for what came before, in pixels. */
const NEAR_START = 400;
/** The events in one stretch of the history, and how many stretches are kept while the end is read. */
export const STRETCH = 300;
const KEPT = 4;
const SUBJECT = ["run", "command", "file_path", "path", "url", "pattern", "query", "question", "job", "description"];

const firstLine = (words, most = 90) => {
  const line = String(words).split("\n", 1)[0];
  return line.length > most ? `${line.slice(0, most - 1)}…` : line;
};

/** `words` with every path inside `cwd` written from there. */
const fromHere = (words, cwd) =>
  words
    .split(/(?<=[\s"'=])/u)
    .map((word) => (cwd && word.startsWith(`${cwd}/`) ? word.slice(cwd.length + 1) : word))
    .join("");

/** What a call is about, from whatever its input names: the tool's name is not asked. */
export function callSubject(input) {
  const many = input?.changes ?? input?.ops;
  if (Array.isArray(many)) {
    // A change, or operations: `{read: "a.rs"}`, `{read: {path}}`, or two in one.
    const names = many.flatMap((one) =>
      typeof one === "string"
        ? one
        : [one, one?.read, one?.find, one?.list].map((at) => (typeof at === "string" ? at : (at?.path ?? at?.pattern))),
    );
    return [...new Set(names.filter((name) => typeof name === "string" && name))].join(", ");
  }
  const found = SUBJECT.map((key) => input?.[key]).find((value) => typeof value === "string" && value);
  return found ? firstLine(found) : "";
}

/** A fact the model was told that stands on its own line: the agent's plan, a member started or finished, a setting the harness refused. The rest are quiet. */
const TOLD_ALOUD = (key) => key === "plan" || /^(?:child|set)\./u.test(key);

/** One quiet fact: its key and first words, open onto all it said. */
const factLine = (event) =>
  fold(
    [event.key, firstLine(event.text, 70)].filter(Boolean).join(": "),
    () =>
      [
        el("div", { class: "md" }, ...markdown(event.text ?? "")),
        event.quoted ? el("pre", { class: "code", tabindex: "0", text: event.quoted }) : null,
      ].filter(Boolean),
    { cls: "fold fact" },
  );

/** Quiet facts said one after the other: one dim line naming them, open onto one line each. */
function factsGroup() {
  const body = el("div", { class: "fold-body" });
  const summary = el("summary");
  const keys = [];
  const add = (line) => {
    body.append(line);
    keys.push(line.firstElementChild.textContent.split(":", 1)[0]);
    const more = keys.length > 4 ? ` +${keys.length - 4}` : "";
    summary.textContent = `${keys.length} facts: ${keys.slice(0, 4).join(", ")}${more}`;
  };
  return { node: el("details", { class: "fold told" }, summary, body), add };
}

/** How a call ended, in words; "" when it went well. */
export function endText(how) {
  if (how === "ok") return "";
  if (how === "stopped") return "stopped";
  if (how === "timed_out") return "timed out";
  if (how === "unknown") return "nobody knows what it did";
  if (how?.denied !== undefined) return `refused: ${firstLine(how.denied)}`;
  const exit = how?.failed?.exit;
  if (exit !== null && exit !== undefined) return `exit ${exit}`;
  return "failed";
}

/** `+12 -3` of the changes a result shows. */
function counted(shown) {
  const diffs = (shown ?? []).filter((block) => block.kind === "diff");
  if (diffs.length === 0) return "";
  const sum = (key) => diffs.reduce((total, diff) => total + (diff[key] ?? 0), 0);
  return `+${sum("added")} -${sum("removed")}`;
}

const line = (cls, symbol, ...body) =>
  el(
    "div",
    { class: `line ${cls}` },
    el("span", { class: "sym", "aria-hidden": "true", text: symbol }),
    el("div", {}, ...body),
  );

const words = (value) => el("span", { text: value });

function createCall(part, ctx) {
  const mark = el("span", { class: "sym", "aria-hidden": "true", text: "…" });
  const tail = el("span", { class: "muted" });
  const subject = fromHere(callSubject(part.input), ctx.cwd);
  const summary = el("summary", {}, mark, el("b", { text: part.name }), text(subject ? ` ${subject}` : ""), tail);
  const body = el("div", { class: "fold-body" });
  const node = el("details", { class: "fold call" }, summary, body);
  let result = null;
  let filled = false;
  const fill = () => {
    if (filled || !node.open) return;
    filled = true;
    const asked = el("pre", { class: "code", tabindex: "0", text: JSON.stringify(part.input, null, 2) });
    body.replaceChildren(...(result ? blocksNodes(result.shown, ctx) : [asked]));
  };
  node.addEventListener("toggle", fill);
  return {
    node,
    result: () => result,
    done(event) {
      result = event;
      const wrong = endText(event.how);
      mark.textContent = wrong ? "✘" : "✔";
      node.classList.toggle("wrong", Boolean(wrong));
      const long = event.ms >= 1000 ? lengthText(event.ms) : "";
      const after = [counted(event.shown), long, wrong].filter(Boolean).join(", ");
      tail.textContent = after ? ` · ${after}` : "";
      filled = false;
      fill();
    },
  };
}

/** The words for a list change. */
function listedLine({ item, change }, texts) {
  if (change.do === "add") {
    texts.set(item, change.text);
    return line("note", "☐", words(`${change.question ? "open question" : "to do"}: ${change.text}`));
  }
  const what = texts.get(item) ?? item;
  if (change.do === "close") return line("note", "✔", words(`done: ${what} (${change.level})`));
  if (change.do === "drop") return line("note", "–", words(`dropped: ${what}`));
  return line("note", "·", words(`${change.do}: ${what}`));
}

function faultLine(fault, retry) {
  const next = fault.next ? el("p", { text: fault.next }) : null;
  const again = fault.again_ms
    ? el("p", { class: "muted", text: `It may work again at ${clock(fault.again_ms)}.` })
    : null;
  return line("fault", "!", el("p", { text: fault.what }), next, again, button("Retry", retry));
}

/** An answered question whose log line is shorter than it was: the whole of it, folded. */
function inFull(ask) {
  const fields = ask.want?.kind === "form" ? ask.want.fields : [];
  const whole = fields.length > 1 ? fields.map((field) => field.label) : [ask.title].filter((one) => asking(one).rest);
  return whole.length > 0 ? [fold("the question", () => el("div", { class: "md" }, ...markdown(whole.join("\n\n"))))] : [];
}

/**
 * The log of one session. `events` go in through `append`, a reply's words on
 * the way through `live`. `hooks`: `retry()`, `putBack(seq)`, `promptAt(seq)`,
 * `earlier()`. `foot` is what stands after the last line: the open questions.
 */
export function createLog({ ctx, reading, hooks, foot = null }) {
  const items = el("div", { class: "events", role: "log", "aria-label": "History", "aria-live": "off" });
  const streaming = el("div", {});
  const older = button("↑ earlier", () => hooks.earlier(), "link");
  older.classList.add("older");
  older.hidden = true;
  const node = el("div", { class: "log", tabindex: "0" }, older, items, streaming, foot);
  /** The stretches drawn, oldest first: `{node, last, count}`, with the number of the last event in each. */
  let stretches = [];
  /** The one that lines go into, and whether it is one from before. */
  let into = null;
  let isBefore = false;
  const calls = new Map();
  const asks = new Map();
  const texts = new Map();
  const bySeq = new Map();
  const live = new Map();
  const putBacks = new Map();
  let fault = null;
  /** The run of quiet facts whose line is the last one: `{node, add}`, or a single `{node}` alone. */
  let facts = null;
  let solo = null;

  const atEnd = () => node.scrollHeight - node.scrollTop - node.clientHeight < AT_END;
  const toEnd = () => {
    stuck = true;
    node.scrollTop = node.scrollHeight;
  };
  // Whether the reader was at the end, as of their last scroll: a question that opens below
  // makes the log shorter, and whoever was at the end stays there.
  let stuck = true;
  let lastTop = 0;
  node.addEventListener("scroll", () => {
    // Only a move upwards leaves the end: lines that are laid out late move it without the reader.
    if (atEnd()) stuck = true;
    else if (node.scrollTop < lastTop) stuck = false;
    lastTop = node.scrollTop;
    if (!stuck && !older.hidden && node.scrollTop < NEAR_START) hooks.earlier();
  });
  if (globalThis.ResizeObserver) {
    new ResizeObserver(() => {
      if (stuck) toEnd();
    }).observe(node);
  }

  const DRAW = {
    opened: (e) => {
      ctx.cwd ??= e.cwd;
      return line("note", "▸", words(`Opened in ${e.cwd} on ${e.machine}, ${e.harness}`));
    },
    said: (e) => {
      if (!isBefore) fault?.remove();
      const own = e.by?.is === "owner";
      const who = own ? null : el("p", { class: "muted small", text: authorText(e.by) });
      return line(own ? "said" : "note", own ? "❯" : "↳", who, ...blocksNodes(e.content, ctx));
    },
    replied: (e) => {
      drop(e.id);
      const parts = (e.parts ?? []).map((part) => {
        if (part.type === "text") return el("div", { class: "md" }, ...markdown(part.text));
        if (part.type === "thinking") {
          return fold("thinking", () => el("div", { class: "md muted" }, ...markdown(part.thinking)));
        }
        if (part.type === "redacted_thinking") return el("p", { class: "muted small", text: "thinking (hidden)" });
        if (part.type !== "tool_use") return el("p", { class: "muted", text: unknownText(part) });
        const call = createCall(part, ctx);
        // Its end was read before it, as a line of its own.
        const ended = isBefore ? calls.get(part.id) : null;
        if (ended?.result()) call.done(ended.result());
        ended?.node.remove();
        calls.set(part.id, call);
        return call.node;
      });
      return el("div", { class: "reply" }, ...parts);
    },
    ran: (e) => {
      let call = calls.get(e.call);
      const made = !call;
      if (made) {
        call = createCall({ name: "call", input: {} }, ctx);
        calls.set(e.call, call);
      }
      call.done(e);
      return made ? call.node : null;
    },
    asked: (e) => {
      const said = el("div", { class: "said-back", text: asking(e.title).ask || e.title });
      asks.set(e.id, { said, ask: e });
      const answer = isBefore ? reading.answerTo(e.id) : null;
      if (answer) DRAW.answered(answer);
      return line("asked", "?", said);
    },
    answered: (e) => {
      const held = asks.get(e.ask);
      if (!held) return null;
      const answer = answerText(held.ask, e.value);
      const how = e.assumed ? `assumed: ${answer}` : `${answer} (${authorText(e.by)})`;
      const { ask } = asking(held.ask.title);
      const isMany = held.ask.want?.kind === "form" && held.ask.want.fields.length > 1;
      held.said.replaceChildren(isMany ? how : `${ask || held.ask.title} → ${how}`, ...inFull(held.ask));
      return e.assumed ? line("note", "▲", words(`assumed: ${answer}`)) : null;
    },
    listed: (e) => listedLine(e, texts),
    shown: (e) =>
      line("note", "❯", el("p", { class: "muted small", text: e.asked }), ...blocksNodes(e.blocks, ctx)),
    noted: (e) => line("note", "✎", words(`noted: ${e.text}`)),
    later: (e) => line("note", "⏲", words(`wakes at ${clock(e.due_ms)}: ${e.prompt}`)),
    woke: (e) => line("note", "⏲", words(`woke: ${String(e.result).replaceAll("_", " ")}`)),
    told: (e) => {
      if (e.key === "plan" && e.value?.steps)
        return line("plan", "≡", blockNode({ kind: "steps", steps: e.value.steps }, ctx));
      if (e.key.startsWith("set.")) return line("note", "⚠", words(e.text || `${e.key.slice(4)} was not set`));
      if (e.key.startsWith("child.")) {
        const started = e.value?.outcome;
        return line("note", "↳", words(started ? `a member started: ${started}` : "a member is done"));
      }
      return factLine(e);
    },
    set: (e) => {
      const set = Object.entries(e.values ?? {}).map(([key, value]) => `${key} = ${JSON.stringify(value)}`);
      return line("note", "⚙", words(set.join(", ")));
    },
    ended: (e) => {
      if (!isBefore) for (const item of live.keys()) drop(item);
      if (e.how === "stopped") return line("note", "■", words("stopped"));
      if (e.how === "refused") return line("fault", "!", words("The model refused."));
      if (!e.how?.failed) return null;
      const failed = faultLine(e.how.failed, hooks.retry);
      if (!isBefore) fault = failed;
      return failed;
    },
    rewound: (e) => {
      const left = (e.left ?? []).map((why) => el("p", { class: "muted small", text: `not put back: ${why}` }));
      const back = button("Put back", () => hooks.putBack(e.seq), "link");
      putBacks.set(e.seq, back);
      const before = hooks.eventAt(e.to);
      // Going back to before an earlier rewind takes that one back: what it took back counts again.
      const undone = before?.event === "rewound";
      const to = undone
        ? `the rewind to before “${hooks.promptAt(before.to) || `event ${before.to}`}”`
        : hooks.promptAt(e.to);
      const changed = e.touched?.length ?? 0;
      const files = changed > 0 ? `, ${changed} ${changed === 1 ? "file" : "files"} put back` : "";
      return line(
        "note",
        "⤺",
        words(
          undone
            ? `undone: ${to} counts no more, and what it took back is back${files} `
            : `went back to before ${to ? `“${to}”` : `event ${e.to}`}${files} `,
        ),
        back,
        ...left,
      );
    },
    seen: () => line("note", "·", words("Something happened here; its record is not on this machine any more.")),
    folding: (e) => line("note", "·", words(e.off ? "nothing was folded up" : "folding the conversation up")),
    folded: (e) =>
      fold(["folded up: ", firstLine(e.summary, 70)], () => el("div", { class: "md" }, ...markdown(e.summary ?? "")), {
        cls: "fold fact",
      }),
    closed: () => line("note", "×", words("The session ended.")),
    window: () => null,
  };

  function drop(item) {
    live.get(item)?.node.remove();
    live.delete(item);
  }

  function draw(event) {
    const make = Object.hasOwn(DRAW, event.event) ? DRAW[event.event] : null;
    try {
      return make ? make(event) : line("note", "·", words(unknownText(event)));
    } catch {
      return line("note", "·", words(`(an ${event.event} line that cannot be read)`));
    }
  }

  /** Put a line at the end; answers how many lines that added. Quiet facts said one after the other share one, so a start never reads as a wall. */
  function place(event, made) {
    const quiet = event.event === "told" && !TOLD_ALOUD(event.key);
    const last = into.node.lastElementChild;
    if (quiet && facts && last === facts.node) {
      facts.add(made);
      return 0;
    }
    if (quiet && solo && last === solo) {
      facts = factsGroup();
      solo.replaceWith(facts.node);
      facts.add(solo);
      facts.add(made);
      solo = null;
      return 0;
    }
    facts = null;
    solo = quiet ? made : null;
    into.node.append(made);
    return 1;
  }

  /** Draw events into the stretch that is open; answers how many lines that added. */
  function drawInto(events) {
    let added = 0;
    for (const event of events) {
      const made = draw(event);
      into.last = event.seq;
      into.count += 1;
      if (!made) continue;
      made.dataset.seq = event.seq;
      bySeq.set(event.seq, made);
      added += place(event, made);
    }
    if (events.some((event) => event.event === "rewound")) markDead();
    return added;
  }

  function markDead() {
    const dead = reading.dead();
    for (const [seq, made] of bySeq) made.classList.toggle("rewound", dead.has(seq));
    for (const [seq, back] of putBacks) back.hidden = dead.has(seq) || !hooks.canRewind();
  }

  const open = () => ({ node: el("div", {}), last: 0, count: 0 });

  /** Let the oldest stretches go; answers the number of the last event that went, 0 when none did. */
  function letGo() {
    let last = 0;
    while (stretches.length > KEPT) {
      const [oldest] = stretches.splice(0, 1);
      oldest.node.remove();
      ({ last } = oldest);
    }
    if (last === 0) return 0;
    for (const seq of bySeq.keys()) if (seq <= last) bySeq.delete(seq);
    for (const seq of putBacks.keys()) if (seq <= last) putBacks.delete(seq);
    return last;
  }

  return {
    node,
    atEnd: () => stuck,
    toEnd,
    /** Whether there is more before what is shown. */
    hasEarlier(has) {
      older.hidden = !has;
    },
    /** Have the reader hear of what comes from now on. */
    announce: () => items.setAttribute("aria-live", "polite"),
    /** Bring a node of the foot to the top, and stay there. Only the log scrolls, never a frame around the page. */
    show(shown) {
      if (!shown) return;
      stuck = false;
      node.scrollTop += shown.getBoundingClientRect().top - node.getBoundingClientRect().top;
      lastTop = node.scrollTop;
    },
    /** New events, already taken into the reading. Answers how many lines they added, and the number of the last event that was let go for them. */
    append(events) {
      const stick = stuck;
      let added = 0;
      for (let from = 0; from < events.length;) {
        if (!into || into.count >= STRETCH) {
          into = open();
          stretches.push(into);
          items.append(into.node);
          facts = null;
          solo = null;
        }
        const some = events.slice(from, from + STRETCH - into.count);
        from += some.length;
        added += drawInto(some);
      }
      const gone = stick ? letGo() : 0;
      if (stick) toEnd();
      return { added, gone };
    },
    /** The stretch before what is shown, already taken into the reading. What is on the screen stays where it is. */
    prepend(events) {
      const held = { into, facts, solo };
      const mark = stretches[0]?.node;
      const top = mark?.getBoundingClientRect?.().top ?? 0;
      into = open();
      facts = null;
      solo = null;
      isBefore = true;
      drawInto(events);
      items.insertBefore(into.node, mark ?? null);
      stretches = [into, ...stretches];
      isBefore = false;
      ({ into, facts, solo } = held);
      into ??= stretches[0];
      if (reading.dead().size > 0) markDead();
      node.scrollTop += (mark?.getBoundingClientRect?.().top ?? 0) - top;
      lastTop = node.scrollTop;
    },
    /** Words of a reply that is on the way; the event that holds it takes their place. */
    live({ item, text: more, thinking, again }) {
      const stick = stuck;
      let held = live.get(item);
      if (!held) {
        const said = document.createTextNode("");
        const state = el("p", { class: "muted small" });
        held = { said, state, node: el("div", { class: "reply live" }, state, el("div", { class: "pre" }, said)) };
        live.set(item, held);
        streaming.append(held.node);
      }
      if (again !== undefined) {
        held.said.data = "";
        held.state.textContent = `asking again: ${again}`;
      }
      if (more !== undefined) {
        held.said.appendData(more);
        held.state.textContent = "";
      }
      if (thinking !== undefined && held.said.length === 0) held.state.textContent = "thinking…";
      if (stick) toEnd();
    },
  };
}
