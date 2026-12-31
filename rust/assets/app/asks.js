// The one form for every kind of question (session/ask.rs): a permission with
// its grants, a form with its fields, or free text. What the team recommends is
// filled in, and what was filled in before the page went away; the first answer
// wins, and a refusal says who gave it.

import { enc, followStream, newId, sendOrder } from "./api.js";
import { button, el, input, labelled, statusLine, text } from "./dom.js";
import { agoText, dateTime, inText, rightNow } from "./format.js";
import { blocksNodes, refNode, unknownText } from "./blocks.js";
import { inline, markdown } from "./markdown.js";

/** The longest question that is read at a glance, and the longest hint that stands before one. */
const GLANCE = 160;
const TAG = 40;

/** An option that its asker marks as the one it would take says so apart from its name. */
const ADVISED = /\s*\(recommended\)\s*$/iu;

/** Who gave an answer or said something. */
export function authorText(by) {
  if (by?.is === "owner") return by.at ? `you, at the ${by.at}` : "you";
  if (by?.is === "session") return `team ${by.session}`;
  if (by?.is === "peer") return by.name;
  return "the harness";
}

/** What a question is called where there is no room for all of it: its tag, else the sentence that asks. */
const shortOf = ({ label, help }) => (help && help.length <= TAG ? help : asking(label).ask || label);

/** A question and its answer on one line: a question mark needs no colon after it. */
const answered = (question, shown) => `${question}${question.endsWith("?") ? "" : ":"} ${shown}`;

/** An answer in words, a choice by its label, several questions a line each. A permission is answered with one of its grants; anything else is a refusal, as the daemon reads it. */
export function answerText(ask, value) {
  const words = (one) => (typeof one === "string" ? one : JSON.stringify(one));
  if (ask?.want?.kind === "permit") {
    const grant = Number.isSafeInteger(value?.allow) ? ask.want.grants?.[value.allow] : null;
    if (grant) return grant.label;
    const why = typeof value?.deny === "string" ? value.deny : "";
    return why ? `no: ${why}` : "no";
  }
  if (ask?.want?.kind !== "form") return value === null ? "no answer" : words(value);
  const { fields } = ask.want;
  const said = fields.flatMap((field) => {
    const given = value?.[field.key];
    if (given === undefined || given === null) return [];
    const label = (one) =>
      field.is.options?.find((o) => o.value === one)?.label.replace(ADVISED, "") ?? words(one);
    let shown = Array.isArray(given) ? given.map(label).join(", ") : label(given);
    if (field.is.kind === "secret") shown = "given";
    return [fields.length === 1 ? shown : answered(shortOf(field), shown)];
  });
  return said.join("\n") || "no answer";
}

export function stopsText(stops) {
  if (stops === "nothing") return "stops nothing";
  return stops?.item ? `stops 1 item: ${stops.item}` : "stops the team";
}

/** How long a grant holds, where its label does not say so. */
const scopeText = ({ scope, label }) => {
  if (scope === "once") return "";
  if (scope === "session") return label.includes("session") ? "" : "for this session";
  if (!scope?.project) return "";
  const until = scope.project.until_ms ? ` until ${dateTime(scope.project.until_ms)}` : "";
  return `in ${scope.project.root}${until}`;
};

/** A question that comes with its whole story: the sentence that asks, and the rest in Markdown. */
export function asking(words) {
  const whole = String(words ?? "").trim();
  if (whole.length <= GLANCE && !whole.includes("\n")) return { ask: whole, rest: "" };
  const sentences = whole.split(/(?<=[.!?][)"'”]?)\s+|\n+/u);
  const ask = sentences.findLast((one) => /\?[)"'”]?$/u.test(one) && one.length <= 2 * GLANCE);
  if (!ask) return { ask: "", rest: whole };
  return { ask: ask.replace(/^(?:[-*#>]+|\d+[.)])\s+/u, ""), rest: whole.replace(ask, "").trim() };
}

/** Words inside a line's place, which keep their line breaks. */
const lines = (words) =>
  words.split("\n").flatMap((line, at) => (at > 0 ? [el("br"), ...inline(line)] : inline(line)));

const story = (rest) => (rest ? el("div", { class: "md story" }, ...markdown(rest)) : null);

/** What was filled in and not sent, kept for as long as the tab lives: a page that is loaded again goes on with it. */
const keptAs = (ask) => `ask/${ask.id}`;
function kept(ask) {
  try {
    return JSON.parse(sessionStorage.getItem(keptAs(ask))) ?? undefined;
  } catch {
    return undefined;
  }
}
function keep(ask, value) {
  try {
    if (value === undefined) sessionStorage.removeItem(keptAs(ask));
    else sessionStorage.setItem(keptAs(ask), JSON.stringify(value));
  } catch {
    // A browser that keeps nothing: the form is filled in again.
  }
}

/** What stands at the end of a form, in sight however long it is: its buttons, and how the answer fares. */
const formFoot = (note, ...buttons) => el("div", { class: "ask-foot" }, ...buttons, note);

function permitControls(ask, send, { note }) {
  const { allow: recommended, deny: advisedWhy } = ask.recommended ?? {};
  // Without a word from the team, what can be taken back starts on its first grant.
  const first = recommended ?? (ask.undoable && typeof advisedWhy !== "string" ? 0 : undefined);
  const why = input("", {
    "aria-label": "Why not, or what to change (optional)",
    placeholder: "why not, or what to change (optional)",
  });
  // What is allowed once is what the question shows. What holds longer names what it is for: a folder, a rule.
  const isSaid = ({ scope, what, label }) => scope === "once" || label.includes(what);
  const allows = ask.want.grants.map((grant, at) =>
    button(grant.label, () => send({ allow: at }), at === first ? "primary" : ""),
  );
  const rows = ask.want.grants.map((grant, at) => {
    const says = [at === recommended ? "recommended" : "", scopeText(grant)].filter(Boolean).join(" · ");
    return el(
      "div",
      { class: "grant" },
      allows[at],
      isSaid(grant) ? null : el("code", { text: grant.what }),
      el("span", { class: "muted small", text: says }),
    );
  });
  // What cannot be taken back starts on Deny, unless the team recommends a grant.
  const advised = typeof advisedWhy === "string" || (!ask.undoable && !Number.isSafeInteger(recommended));
  const deny = button("Deny", () => send({ deny: why.value.trim() }), advised ? "primary" : "danger");
  const node = el("div", { class: "grants" }, ...rows, el("div", { class: "grant" }, deny, why), note);
  return { node, buttons: [...allows, deny] };
}

/** A group of radios or checkboxes, and a box for one's own words where the field takes them. */
function choiceControl(field, start, name) {
  const { options, many, free } = field.is;
  const chosen = [start].flat();
  const boxes = options.map((option) => {
    const box = el("input", { type: many ? "checkbox" : "radio", name, value: option.value });
    box.checked = chosen.includes(option.value);
    const says = el(
      "span",
      { class: "option" },
      el("b", {}, ...inline(option.label.replace(ADVISED, ""))),
      ADVISED.test(option.label) ? el("span", { class: "advised", text: " recommended" }) : null,
      option.help ? el("span", { class: "help" }, text(" "), ...lines(option.help)) : null,
      option.preview ? el("span", { class: "preview", text: option.preview }) : null,
    );
    return { box, row: el("label", { class: "field check" }, box, says) };
  });
  const own = free
    ? input("", {
        "aria-label": `${field.label}: your own words`,
        placeholder: options.length > 0 ? "Something else: type it here" : "Type your answer",
        autocomplete: "off",
      })
    : null;
  // What is recommended in words that are none of the options.
  const stray = chosen.find((one) => typeof one === "string" && options.every((o) => o.value !== one));
  if (own && stray) own.value = stray;
  if (own && !many) {
    own.addEventListener("input", () => {
      if (own.value) for (const { box } of boxes) box.checked = false;
    });
    for (const { box } of boxes) {
      box.addEventListener("change", () => {
        own.value = "";
      });
    }
  }
  const { ask, rest } = asking(field.label);
  const node = el(
    "fieldset",
    {},
    el("legend", {}, ...inline(ask || field.help || "Your answer")),
    story(rest),
    ...boxes.map((b) => b.row),
    own ? el("div", { class: "own" }, own) : null,
  );
  const read = () => {
    const picked = boxes.filter((b) => b.box.checked).map((b) => b.box.value);
    const words = own?.value.trim();
    if (words) return many ? [...picked, words] : words;
    if (many) return picked.length > 0 ? picked : undefined;
    return picked[0];
  };
  return { node, read };
}

const TYPED = { number: "number", date: "date", path: "text", secret: "password" };

function typedControl(field, start) {
  const { kind, lines = 1, min, max, step } = field.is;
  const long = kind === "text" && lines > 1;
  const value = start === undefined || start === null ? "" : String(start);
  const box = long
    ? el("textarea", { rows: Math.min(lines, 8) })
    : el("input", { type: TYPED[kind] ?? "text", autocomplete: "off" });
  if (kind === "number") {
    const limits = Object.entries({ min, max, step: step ?? "any" });
    for (const [key, limit] of limits) {
      if (limit !== undefined && limit !== null) box.setAttribute(key, limit);
    }
  }
  box.value = value;
  const read = () => {
    const typed = kind === "secret" ? box.value : box.value.trim();
    if (typed === "") return null;
    return kind === "number" ? Number(typed) : typed;
  };
  return { node: labelled(field.label, box), read };
}

/** One field: `{node, read}`, where `read` answers `undefined` for nothing filled in. */
export function fieldControl(field, start, name) {
  const { kind } = field.is;
  if (kind === "switch") {
    const box = el("input", { type: "checkbox" });
    box.checked = start === true;
    return { node: el("label", { class: "field check" }, box, text(field.label)), read: () => box.checked };
  }
  if (kind === "choice") return choiceControl(field, start, name);
  if (kind === "text" || Object.hasOwn(TYPED, kind)) return typedControl(field, start);
  return { node: el("p", { class: "muted", text: `${field.label}: ${unknownText(field.is)}` }), read: () => null };
}

/** The answer a form holds, or the label of the first required field that is empty. */
export function formAnswer(controls) {
  const value = {};
  for (const { field, read } of controls) {
    const given = read();
    if (given === undefined || given === null) {
      if (field.required) return { missing: field.label };
      continue;
    }
    value[field.key] = given;
  }
  return { value };
}

const isGiven = (value) => value !== undefined && value !== null;

/** The fields of a form, each with its number when there are several, and one button that sends them all. */
function formControls(ask, send, { note, say }) {
  const { fields } = ask.want;
  const before = kept(ask) ?? {};
  const isMany = fields.length > 1;
  const controls = fields.map((field, at) => {
    const start = before[field.key] ?? ask.recommended?.[field.key] ?? field.now;
    const made = fieldControl(field, start, `${ask.id}-${field.key}`);
    const isTag = Boolean(field.help) && field.help.length <= TAG;
    const tag = [isMany ? `${at + 1} of ${fields.length}` : "", isMany && isTag ? field.help : ""];
    const below = field.help && !isTag ? el("p", { class: "muted small", text: field.help }) : null;
    // The card's own heading asks what a lone field asks.
    const isSaid = !isMany && field.label === ask.title && field.is.kind === "choice";
    const node = el(
      "div",
      { class: `part${isSaid ? " said" : ""}` },
      isMany ? el("p", { class: "tag", text: tag.filter(Boolean).join(" · ") }) : null,
      made.node,
      below,
    );
    return { field, read: made.read, node };
  });
  const count = el("span", { class: "muted small" });
  const needed = controls.filter(({ field }) => field.required);
  const tell = () => {
    const given = needed.filter(({ read }) => isGiven(read())).length;
    count.textContent = isMany && needed.length > 0 ? `${given} of ${needed.length} answered` : "";
  };
  tell();
  const change = () => {
    const filled = controls.filter(({ field }) => field.is.kind !== "secret");
    keep(ask, Object.fromEntries(filled.map(({ field, read }) => [field.key, read()])));
    for (const { node } of controls) node.classList.toggle("missing", false);
    say("");
    tell();
  };
  const submit = (event) => {
    event.preventDefault();
    const answer = formAnswer(controls);
    if (!answer.missing) {
      send(answer.value);
      return;
    }
    const { node, field } = controls.find(({ field: one, read }) => one.required && !isGiven(read()));
    node.classList.toggle("missing", true);
    node.scrollIntoView?.({ block: "center" });
    say(isMany ? `“${shortOf(field)}” is not answered yet.` : `${field.label} is required.`, true);
  };
  const go = button("Send answer", null, "primary");
  go.type = "submit";
  const node = el(
    "form",
    { class: "answer", novalidate: true, on: { submit, input: change, change } },
    ...controls.map((c) => c.node),
    formFoot(note, go, count),
  );
  return { node, buttons: [go] };
}

function textControls(ask, send, { note, say }) {
  const box = el("textarea", { rows: 3, "aria-label": ask.title });
  box.value = kept(ask) ?? (typeof ask.recommended === "string" ? ask.recommended : "");
  const submit = (event) => {
    event.preventDefault();
    if (box.value.trim()) send(box.value.trim());
    else say("Write an answer first.", true);
  };
  const go = button("Send answer", null, "primary");
  go.type = "submit";
  const change = () => keep(ask, box.value);
  box.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.altKey && !event.isComposing) submit(event);
  });
  const node = el("form", { class: "answer", on: { submit, input: change } }, box, formFoot(note, go));
  return { node, buttons: [go] };
}

function controlsOf(ask, send, line) {
  if (ask.want.kind === "permit") return permitControls(ask, send, line);
  if (ask.want.kind === "form") return formControls(ask, send, line);
  if (ask.want.kind === "text") return textControls(ask, send, line);
  const words = `${unknownText(ask.want)} Answer it where it was asked.`;
  return { node: el("div", {}, el("p", { class: "muted", text: words }), line.note), buttons: [] };
}

/** How long it takes a lost answer to be found in the log before the daemon's own words are shown. */
const LOOK_MS = 3000;

/** The `answered` event of an ask, read from the session's log after event `after`; null when none shows in time. */
export function answeredBy(session, ask, { after = 0, base, fetchFn, limit = LOOK_MS } = {}) {
  return new Promise((resolve) => {
    let stream = null;
    const done = (event) => {
      clearTimeout(timer);
      stream?.stop();
      resolve(event);
    };
    const timer = setTimeout(() => done(null), limit);
    stream = followStream({
      base,
      path: `/sessions/${enc(session)}/events`,
      query: () => ({ after }),
      ...(fetchFn && { fetchFn }),
      onEvent: (event) => {
        if (event.event === "answered" && event.ask === ask) done(event);
      },
      onEnd: () => done(null),
    });
  });
}

/**
 * Answers for asks. A repeat of the same value goes under the same order id, so
 * an answer whose reply was lost has one effect. `find(session, ask)` looks up
 * who was first when the daemon says it was already answered.
 */
export function createAnswerer(api, find) {
  const sent = new Map();
  return async (session, ask, value) => {
    const key = `${session}/${ask.id}`;
    const words = JSON.stringify(value);
    if (sent.get(key)?.words !== words) sent.set(key, { id: newId(), words });
    try {
      const reply = await sendOrder(api, session, { do: "answer", ask: ask.id, value }, sent.get(key).id);
      return { ok: true, queued: reply?.taken === false };
    } catch (error) {
      if (error.status === 0) return { ok: false, error: "Not sent: the daemon is not answering. Try again." };
      const first = error.status === 409 ? await find(session, ask.id) : null;
      if (!first) return { ok: false, error: error.message };
      return { ok: false, error: `Already answered by ${authorText(first.by)}: ${answerText(ask, first.value).replaceAll("\n", "; ")}.` };
    }
  };
}

/** How long it has waited (`at_ms`, since it was asked) and how long it still will; nothing for what is not known. */
export function waitText(ask, now) {
  const waited = ask.at_ms ? `asked ${agoText(ask.at_ms, now)}` : "";
  const left = ask.until_ms ? `expires ${inText(ask.until_ms, now)}` : "";
  return [waited, left].filter(Boolean).join(" · ");
}

/**
 * One question as a card. `answer(value)` sends it and answers
 * `{ok, queued, error}`; a card that was answered says by whom and loses its
 * controls. `elsewhere` is for a harness whose questions are answered only in
 * its own window; `beside` stands with the facts. `tick(now)` renews the age
 * without touching the form.
 */
export function askCard(ask, { ctx, answer, from = "", elsewhere = false, beside = null, now = rightNow() }) {
  const { node: note, say } = statusLine();
  const line = { note, say };
  const aged = (waited) => (waited ? ` · ${waited}` : "");
  const age = el("span", { class: "muted small", text: aged(waitText(ask, now)) });
  let isSending = false;
  const send = async (value) => {
    if (isSending) return;
    isSending = true;
    for (const one of controls.buttons) one.disabled = true;
    say("sending…");
    const done = await answer(value);
    isSending = false;
    // One that was taken is not sent twice; one that was not can be sent again.
    for (const one of controls.buttons) one.disabled = done.ok;
    if (done.ok) keep(ask, undefined);
    if (done.queued) say("Sent. The team has not taken it yet.");
    else say(done.ok ? "✔ Sent. The team goes on." : done.error, !done.ok);
  };
  const words = "Answer it in the window where this team runs.";
  const controls = elsewhere
    ? { node: el("div", {}, el("p", { class: "muted", text: words }), note), buttons: [] }
    : controlsOf(ask, send, line);
  const { ask: title, rest } = asking(ask.title);
  // Several questions each have a heading of their own, and the ask may be named by the first one's words.
  const fields = ask.want.kind === "form" ? ask.want.fields : [];
  const count = Math.max(1, fields.length);
  const isToldBelow = count > 1 && fields.some((field) => field.label === ask.title);
  const facts = el(
    "p",
    { class: "ask-facts" },
    el("span", { class: "sym warn", "aria-hidden": "true", text: "? " }),
    from ? el("b", { text: `${from} · ` }) : null,
    el("span", { class: "muted small", text: `${count > 1 ? `${count} questions · ` : ""}${stopsText(ask.stops)}` }),
    age,
    ask.about ? el("span", { class: "small" }, text(" · about "), refNode(ask.about, ctx)) : null,
    beside,
  );
  const why = el("div", { class: "why-blocks" }, isToldBelow ? null : story(rest), ...blocksNodes(ask.why, ctx), adviceNode(ask));
  const heading = count > 1 ? null : el("h3", {}, ...(ask.want.kind === "permit" ? [text(title)] : inline(title || "A question")));
  const named = { class: "ask", "data-ask": ask.id, tabindex: "-1", "aria-label": title || "A question" };
  const node = el("article", named, facts, heading, why, controls.node);
  return {
    node,
    tick: (at) => {
      age.textContent = aged(waitText(ask, at));
    },
    forget: () => keep(ask, undefined),
    close: (how) => {
      keep(ask, undefined);
      controls.node.replaceChildren(note);
      say(how);
    },
  };
}

/** Why the team would choose what it recommends. */
function adviceNode(ask) {
  if (!ask.because) return null;
  const choice = answerText(ask, ask.recommended);
  return el("p", { class: "small" }, el("b", { text: `Recommended: ${choice}. ` }), ...inline(ask.because));
}

/** A choice the team made without you (`now.assumed`): one line, open onto the same form to answer that ask again. */
export function assumedRow({ ask, value }, { ctx, answer }) {
  const card = askCard(
    { ...ask, recommended: value, stops: "nothing" },
    { ctx, answer: (changed) => answer(ask, changed) },
  );
  const summary = el("summary", { text: `▲ assumed: ${ask.title} → ${answerText(ask, value).replaceAll("\n", "; ")} · change` });
  return el("details", { class: "fold assumed" }, summary, card.node);
}
