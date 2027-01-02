// A session's log as a page shows it, from its end: earlier stretches are put above when they are
// asked for, and the oldest are let go while the newest are read. It draws the messages of the session's
// AG-UI stream. A line that something later finishes (a call, a question) is filled in where it stands,
// so that scrolling and a selection survive.

import { activityOf, blocksOf, isHidden, isOwner, marks, seqOf, wordsOf } from "../agui.js";
import { button, el, text } from "../dom.js";
import { clock, lengthText } from "../format.js";
import { markdown } from "../markdown.js";
import { blockNode, blocksNodes, fold } from "../blocks.js";
import { answerText, asking, authorText } from "../asks.js";
import { isUndone } from "../reading.js";
import { fileLink } from "../holder.js";

/** How near the end counts as being there, in pixels. */
const AT_END = 40;
/** How near the beginning asks for what came before, in pixels. */
const NEAR_START = 400;
/** The lines in one stretch of the history, and how many stretches are kept while the end is read. */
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
const factLine = ({ key, text: said = "", quoted }) =>
  fold(
    [key, firstLine(said, 70)].filter(Boolean).join(": "),
    () =>
      [
        el("div", { class: "md" }, ...markdown(said)),
        quoted ? el("pre", { class: "code", tabindex: "0", text: quoted }) : null,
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

/** What a call was given; `undefined` until all of it is here. */
function inputOf(call) {
  try {
    return JSON.parse(call.function.arguments);
  } catch {
    return undefined;
  }
}

/** A call, filled in by `done` with the message that holds its result. */
function createCall(name, input, ctx) {
  const mark = el("span", { class: "sym", "aria-hidden": "true", text: "…" });
  const tail = el("span", { class: "muted" });
  const subject = fromHere(callSubject(input), ctx.cwd);
  const about = subject ? [text(" "), fileLink(subject, subject) ?? text(subject)] : [];
  const summary = el("summary", {}, mark, el("b", { text: name }), ...about, tail);
  const body = el("div", { class: "fold-body" });
  const node = el("details", { class: "fold call" }, summary, body);
  let result = null;
  let filled = false;
  const fill = () => {
    if (filled || !node.open) return;
    filled = true;
    const asked = el("pre", { class: "code", tabindex: "0", text: JSON.stringify(input, null, 2) });
    body.replaceChildren(...(result ? blocksNodes(blocksOf(result), ctx) : [asked]));
  };
  node.addEventListener("toggle", fill);
  return {
    node,
    done(message) {
      result = message;
      const { how, ms } = marks(message);
      const wrong = endText(how);
      mark.textContent = wrong ? "✘" : "✔";
      node.classList.toggle("wrong", Boolean(wrong));
      const long = ms >= 1000 ? lengthText(ms) : "";
      const after = [counted(blocksOf(message)), long, wrong].filter(Boolean).join(", ");
      tail.textContent = after ? ` · ${after}` : "";
      filled = false;
      fill();
    },
  };
}

/** The mark of a list change, by what it did. */
const LISTED = {
  add: "☐",
  start: "▸",
  done: "✔",
  close: "✔",
  verify: ({ ok }) => (ok ? "✔" : "✘"),
  fail: "!",
  cancel: "–",
  give: "→",
};

function listedMark(change) {
  const found = Object.hasOwn(LISTED, change?.do) ? LISTED[change.do] : "·";
  return typeof found === "string" ? found : found(change);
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

/** Marks of activities that say no more than their words. */
const SIGNS = { opened: "▸", noted: "✎", woke: "⏲", set: "⚙", closed: "×" };

/** A line of an activity that has nothing of its own to draw; none where nobody needs to read it. */
const plainLine = (kind, { say }) => (say ? line("note", SIGNS[kind] ?? "·", words(say)) : null);

/** What each activity draws beside its words. `log` is what it may ask of the log. */
const ACTIVITIES = {
  part: ({ say }) => el("p", { class: "muted", text: say }),
  listed: ({ say, change }) => (say ? line("note", listedMark(change), words(say)) : null),
  shown: ({ asked, blocks }, { ctx }) =>
    line("note", "❯", el("p", { class: "muted small", text: asked }), ...blocksNodes(blocks, ctx)),
  rang: ({ say, files }, { ctx }) => line("note", "✆", words(say), ...blocksNodes(files, ctx)),
  later: ({ due_ms: due, prompt }) => line("note", "⏲", words(`wakes at ${clock(due)}: ${prompt}`)),
  told: (fact, { ctx }) => {
    const { key, value, say } = fact;
    if (key === "plan" && value?.steps) {
      return line("plan", "≡", blockNode({ kind: "steps", steps: value.steps }, ctx));
    }
    if (key.startsWith("set.")) return line("note", "⚠", words(say || `${key.slice(4)} was not set`));
    if (key.startsWith("child.")) return line("note", "↳", words(say));
    return factLine(fact);
  },
  folded: ({ summary }) =>
    fold(["folded up: ", firstLine(summary, 70)], () => el("div", { class: "md" }, ...markdown(summary)), {
      cls: "fold fact",
    }),
  ended: ({ how, say }, { retry }) => {
    if (how === "stopped") return line("note", "■", words(say));
    return how.failed ? faultLine(how.failed, retry) : line("fault", "!", words(say));
  },
};

/** An answered question: what was asked, what was chosen and by whom. */
function answeredNodes(ask) {
  const { by, value, assumed } = ask.answer;
  const answer = answerText(ask, value);
  const how = assumed ? `assumed: ${answer}` : `${answer} (${authorText(by)})`;
  const isMany = ask.want?.kind === "form" && ask.want.fields.length > 1;
  return [isMany ? how : `${asking(ask.title).ask || ask.title} → ${how}`, ...inFull(ask)];
}

/** A question, which has its answer in it once there is one. */
function createAsked() {
  const said = el("div", { class: "said-back" });
  return {
    node: line("asked", "?", said),
    fill({ content: ask }) {
      said.replaceChildren(...(ask.answer ? answeredNodes(ask) : [asking(ask.title).ask || ask.title]));
    },
  };
}

function saidLine(message, ctx) {
  const own = isOwner(message);
  const who = own ? null : el("p", { class: "muted small", text: authorText(marks(message).by) });
  return line(own ? "said" : "note", own ? "❯" : "↳", who, ...blocksNodes(blocksOf(message), ctx));
}

const thoughtFold = (message) =>
  fold("thinking", () => el("div", { class: "md muted" }, ...markdown(wordsOf(message))));

/** Whether a line only tells what the model was told, for whoever wants to know. */
const isQuiet = (message) => activityOf(message) === "told" && !TOLD_ALOUD(message.content.key);

/**
 * The log of one session, of what `screen` (agui.js) holds. Messages that are whole go in through `draw`,
 * again when something of them changed; one on its way through `write`. `hooks`: `retry()`, `putBack(seq)`,
 * `canRewind()`, `earlier()`. `foot` is what stands after the last line: the open questions.
 */
export function createLog({ ctx, screen, hooks, foot = null }) {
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
  /** What was drawn of each message: `{node, seq, fill}`; `node` is none where it has no line of its own. */
  const drawn = new Map();
  const calls = new Map();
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

  /** A reply: its words, and its calls as they come. */
  function createReply(message) {
    const hidden = isHidden(message);
    const reply = el("div", { class: "reply" }, hidden ? el("p", { class: "muted small", text: "thinking (hidden)" }) : null);
    let isSaid = false;
    const known = new Set();
    return {
      node: reply,
      fill(now) {
        const said = wordsOf(now);
        if (!isSaid && said) {
          isSaid = true;
          reply.append(el("div", { class: "md" }, ...markdown(said)));
        }
        for (const call of now.toolCalls ?? []) {
          const input = known.has(call.id) || marks(call).void ? undefined : inputOf(call);
          if (input === undefined) continue;
          known.add(call.id);
          reply.append(callNode(call, input));
        }
      },
    };
  }

  function callNode(call, input) {
    const made = createCall(call.function.name, input, ctx);
    const result = screen.resultOf(call.id);
    if (result) {
      // Its end was read before it, as a line of its own.
      calls.get(call.id)?.node.remove();
      made.done(result);
    }
    calls.set(call.id, made);
    return made.node;
  }

  /** The end of a call goes into the call's line; one whose call is not here has a line. */
  function returned(message) {
    const call = calls.get(message.toolCallId);
    if (call) {
      call.done(message);
      return { node: null };
    }
    const alone = createCall("call", {}, ctx);
    alone.done(message);
    calls.set(message.toolCallId, alone);
    return { node: alone.node };
  }

  function rewoundLine(message) {
    const { to, undoes, touched = [], left = [] } = message.content;
    const seq = seqOf(message);
    const back = button("Put back", () => hooks.putBack(seq), "link");
    putBacks.set(seq, back);
    const at = (event) => screen.messages.find((one) => seqOf(one) === event);
    const nameOf = (event) => {
      const [first] = wordsOf(at(event) ?? {}).split("\n", 1);
      return first ? `“${first}”` : `event ${event}`;
    };
    const count = touched.length;
    const files = count > 0 ? `, ${count} ${count === 1 ? "file" : "files"} put back` : "";
    // Going back to before an earlier rewind takes that one back: what it took back counts again.
    const said = undoes
      ? `undone: the rewind to before ${nameOf(at(to)?.content.to ?? to)} counts no more, and what it took back is back${files} `
      : `went back to before ${nameOf(to)}${files} `;
    const stays = left.map((why) => el("p", { class: "muted small", text: `not put back: ${why}` }));
    return line("note", "⤺", words(said), back, ...stays);
  }

  function activity(message) {
    const kind = activityOf(message);
    const { content } = message;
    // The question itself lies further back than what is held.
    if (kind === "asked") return content.title ? createAsked() : { node: null };
    if (kind === "rewound") return { node: rewoundLine(message) };
    const own = Object.hasOwn(ACTIVITIES, kind) ? ACTIVITIES[kind] : null;
    const made = own ? own(content, { ctx, retry: hooks.retry }) : plainLine(kind, content);
    if (kind === "ended" && content.how.failed && !isBefore) fault = made;
    return { node: made };
  }

  function make(message) {
    switch (message.role) {
      case "assistant":
        return createReply(message);
      case "reasoning":
        return { node: thoughtFold(message) };
      case "tool":
        return returned(message);
      case "activity":
        return activity(message);
      default:
        // Somebody goes on: a fault from before asks for nothing more.
        if (!isBefore) fault?.remove();
        return { node: saidLine(message, ctx) };
    }
  }

  function drop(id) {
    live.get(id)?.node.remove();
    live.delete(id);
  }

  /** Draw a message, or what is new of it; answers how many lines that added. */
  function drawOne(message) {
    drop(message.id);
    const held = drawn.get(message.id);
    try {
      if (held) {
        held.fill?.(message);
        if (message.role === "tool") calls.get(message.toolCallId)?.done(message);
        return 0;
      }
      const made = make(message);
      made.fill?.(message);
      return put(message, made);
    } catch {
      return put(message, { node: line("note", "·", words("(a line that cannot be read)")) });
    }
  }

  function put(message, made) {
    const seq = seqOf(message);
    drawn.set(message.id, { ...made, seq });
    into.last = Math.max(into.last, seq ?? 0);
    if (!made.node) return 0;
    into.count += 1;
    if (seq !== undefined) made.node.dataset.seq = seq;
    return place(message, made.node);
  }

  /** Put a line at the end; answers how many lines that added. Quiet facts said one after the other share one, so a start never reads as a wall. */
  function place(message, made) {
    const quiet = isQuiet(message);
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

  /** Show what a rewind took back as such, by the state. */
  function markUndone() {
    for (const { node: made, seq } of drawn.values()) made?.classList.toggle("rewound", isUndone(screen, seq));
    for (const [seq, back] of putBacks) back.hidden = isUndone(screen, seq) || !hooks.canRewind();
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
    for (const [id, { seq }] of drawn) if (seq <= last) drawn.delete(id);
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
    markUndone,
    /**
     * Messages that are whole, new or with something new in them. Answers how many lines they added, and the
     * number of the last event that was let go for them.
     */
    draw(messages) {
      const stick = stuck;
      let added = 0;
      for (const message of messages) {
        if (!into || into.count >= STRETCH) {
          into = open();
          stretches.push(into);
          items.append(into.node);
          facts = null;
          solo = null;
        }
        added += drawOne(message);
      }
      const gone = stick ? letGo() : 0;
      if (stick) toEnd();
      return { added, gone };
    },
    /** The messages of the stretch before what is shown. What is on the screen stays where it is. */
    prepend(messages) {
      const held = { into, facts, solo };
      const mark = stretches[0]?.node;
      const top = mark?.getBoundingClientRect?.().top ?? 0;
      into = open();
      facts = null;
      solo = null;
      isBefore = true;
      for (const message of messages) drawOne(message);
      items.insertBefore(into.node, mark ?? null);
      stretches = [into, ...stretches];
      isBefore = false;
      ({ into, facts, solo } = held);
      into ??= stretches[0];
      markUndone();
      node.scrollTop += (mark?.getBoundingClientRect?.().top ?? 0) - top;
      lastTop = node.scrollTop;
    },
    /** A message that is on its way, as far as it came; the whole of it takes its place. */
    write(message) {
      const stick = stuck;
      const { void: isVoid, why } = marks(message);
      let held = live.get(message.id);
      if (!held) {
        const said = document.createTextNode("");
        const state = el("p", { class: "muted small" });
        held = { said, state, node: el("div", { class: "reply live" }, state, el("div", { class: "pre" }, said)) };
        // One at a time is on its way: what came before it was cut off.
        for (const id of live.keys()) drop(id);
        live.set(message.id, held);
        streaming.append(held.node);
      }
      const isThought = message.role === "reasoning";
      const shown = isThought || isVoid ? "" : wordsOf(message);
      if (shown.startsWith(held.said.data)) held.said.appendData(shown.slice(held.said.data.length));
      else held.said.data = shown;
      held.state.textContent = isVoid && why ? `asking again: ${why}` : isThought && !isVoid ? "thinking…" : "";
      if (stick) toEnd();
    },
    /** Nothing is on its way any more. */
    quiet() {
      for (const id of live.keys()) drop(id);
    },
  };
}
