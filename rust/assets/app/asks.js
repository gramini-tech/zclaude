// The one form for every kind of question (session/ask.rs): a permission with
// its grants, a form with its fields, or free text. What the team recommends is
// filled in; the first answer wins, and a refusal says who gave it.

import { enc, followStream, newId, sendOrder } from "./api.js";
import { button, el, input, labelled, text } from "./dom.js";
import { agoText, inText } from "./format.js";
import { blocksNodes, refNode, unknownText } from "./blocks.js";

/** Who gave an answer or said something. */
export function authorText(by) {
  if (by?.is === "owner") return by.at ? `you, at the ${by.at}` : "you";
  if (by?.is === "session") return `team ${by.session}`;
  return "the harness";
}

/** An answer in words, a choice by its label (as `Ask::say`). A permission is answered with one of its grants; anything else is a refusal, as the daemon reads it. */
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
    const label = (one) => field.is.options?.find((o) => o.value === one)?.label ?? words(one);
    let shown = Array.isArray(given) ? given.map(label).join(", ") : label(given);
    if (field.is.kind === "secret") shown = "given";
    return [fields.length === 1 ? shown : `${field.label}: ${shown}`];
  });
  return said.join("\n") || "no answer";
}

export function stopsText(stops) {
  if (stops === "nothing") return "stops nothing";
  return stops?.item ? `stops 1 item: ${stops.item}` : "stops the team";
}

const scopeText = (scope) => {
  if (scope === "once") return "this once";
  if (scope === "session") return "for this session";
  if (!scope?.project) return "";
  const until = scope.project.until_ms ? ` until ${new Date(scope.project.until_ms).toLocaleString()}` : "";
  return `in ${scope.project.root}${until}`;
};

function permitControls(ask, send) {
  const { allow: recommended, deny: advisedWhy } = ask.recommended ?? {};
  const why = input("", { "aria-label": "Why not (optional)", placeholder: "why not (optional)" });
  const rows = ask.want.grants.map((grant, at) => {
    const allow = button(grant.label, () => send({ allow: at }), at === recommended ? "primary" : "");
    const note = [at === recommended ? "recommended" : "", scopeText(grant.scope)].filter(Boolean).join(" · ");
    return el(
      "div",
      { class: "grant" },
      allow,
      el("code", { text: grant.what }),
      el("span", { class: "muted small", text: note }),
    );
  });
  // What cannot be taken back starts on Deny, unless the team recommends a grant.
  const advised = typeof advisedWhy === "string" || (!ask.undoable && !Number.isSafeInteger(recommended));
  const deny = button("Deny", () => send({ deny: why.value.trim() }), advised ? "primary" : "danger");
  return el("div", { class: "grants" }, ...rows, el("div", { class: "grant" }, deny, why));
}

/** A group of radios or checkboxes, and a box for one's own words where the field takes them. */
function choiceControl(field, start, name) {
  const { options, many, free } = field.is;
  const chosen = [start].flat();
  const boxes = options.map((option) => {
    const box = el("input", { type: many ? "checkbox" : "radio", name, value: option.value });
    box.checked = chosen.includes(option.value);
    const help = option.help ? el("span", { class: "muted small", text: ` ${option.help}` }) : null;
    return { box, row: el("label", { class: "field check" }, box, text(option.label), help) };
  });
  const own = free
    ? input("", { "aria-label": `${field.label}: your own words`, placeholder: "or your own words" })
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
  const node = el(
    "fieldset",
    {},
    el("legend", { text: field.label }),
    ...boxes.map((b) => b.row),
    own ? el("div", {}, own) : null,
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

function formControls(ask, send, say) {
  const controls = ask.want.fields.map((field) => {
    const start = ask.recommended?.[field.key] ?? field.now;
    const made = fieldControl(field, start, `${ask.id}-${field.key}`);
    if (field.help) made.node.append(el("span", { class: "muted small", text: field.help }));
    return { field, ...made };
  });
  const submit = (event) => {
    event.preventDefault();
    const answer = formAnswer(controls);
    if (answer.missing) say(`${answer.missing} is required.`);
    else send(answer.value);
  };
  const go = button("Answer", null, "primary");
  go.type = "submit";
  return el("form", { class: "answer", novalidate: true, on: { submit } }, ...controls.map((c) => c.node), go);
}

function textControls(ask, send, say) {
  const box = el("textarea", { rows: 3, "aria-label": ask.title });
  box.value = typeof ask.recommended === "string" ? ask.recommended : "";
  const submit = (event) => {
    event.preventDefault();
    if (box.value.trim()) send(box.value.trim());
    else say("Write an answer first.");
  };
  const go = button("Answer", null, "primary");
  go.type = "submit";
  return el("form", { class: "answer", on: { submit } }, box, go);
}

function controlsOf(ask, send, say) {
  if (ask.want.kind === "permit") return permitControls(ask, send);
  if (ask.want.kind === "form") return formControls(ask, send, say);
  if (ask.want.kind === "text") return textControls(ask, send, say);
  return el("p", { class: "muted", text: `${unknownText(ask.want)} Answer it where it was asked.` });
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
      return { ok: false, error: `Already answered by ${authorText(first.by)}: ${answerText(ask, first.value)}.` };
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
 * its own window. `tick(now)` renews the age without touching the form.
 */
export function askCard(ask, { ctx, answer, from = "", elsewhere = false, now = Date.now() }) {
  const note = el("p", { class: "refused", role: "status" });
  const aged = (waited) => (waited ? ` · ${waited}` : "");
  const age = el("span", { class: "muted small", text: aged(waitText(ask, now)) });
  const say = (words) => {
    note.textContent = words;
  };
  let sending = false;
  const send = async (value) => {
    if (sending) return;
    sending = true;
    say("sending…");
    const done = await answer(value);
    sending = false;
    if (done.queued) say("Sent. The team has not taken it yet.");
    else say(done.ok ? "Answered." : done.error);
  };
  const body = elsewhere
    ? el("p", { class: "muted", text: "Answer it in the window where this team runs." })
    : controlsOf(ask, send, say);
  const head = el(
    "div",
    { class: "ask-head" },
    el("span", { class: "sym warn", "aria-hidden": "true", text: "?" }),
    el("h3", { text: ask.title }),
  );
  const facts = el(
    "p",
    { class: "ask-facts" },
    from ? el("b", { text: `${from} · ` }) : null,
    el("span", { class: "muted small", text: stopsText(ask.stops) }),
    age,
    ask.about ? el("span", { class: "small" }, text(" · about "), refNode(ask.about, ctx)) : null,
  );
  const why = el("div", { class: "why-blocks" }, ...blocksNodes(ask.why, ctx));
  const node = el("article", { class: "ask", "data-ask": ask.id, tabindex: "-1" }, head, facts, why, body, note);
  return {
    node,
    tick: (at) => {
      age.textContent = aged(waitText(ask, at));
    },
    close: (words) => {
      body.hidden = true;
      note.className = "muted small";
      say(words);
    },
  };
}

/** A choice the team made without you (`now.assumed`): one line, open onto the same form to answer that ask again. */
export function assumedRow({ ask, value }, { ctx, answer }) {
  const card = askCard(
    { ...ask, recommended: value, stops: "nothing" },
    { ctx, answer: (changed) => answer(ask, changed) },
  );
  const summary = el("summary", { text: `▲ assumed: ${ask.title} → ${answerText(ask, value)} · change` });
  return el("details", { class: "fold assumed" }, summary, card.node);
}
