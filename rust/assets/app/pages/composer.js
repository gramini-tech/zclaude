// Where you type to a team: send, stop, compact and rewind. What could not be
// sent while the line was down waits here and goes under the same id, so that
// it is said once. Only what the harness can do is drawn.

import { enc, newId, sendOrder } from "../api.js";
import { fieldControl } from "../asks.js";
import { button, el, statusLine } from "../dom.js";
import { rewindCost, prompts } from "../reading.js";
import { createFiles } from "./attach.js";

/** How long a second Esc counts as meaning it. */
const AGAIN_MS = 2000;
/** How many commands are offered at once. */
const OFFERED = 8;
/** How many stretches of the history one click looks through for another message of yours. */
const LOOKS = 10;

/** What going back would do, in lines, before it is done. */
function costLines(screen, seq, rewind) {
  if (rewind !== "talk_and_files") return [el("p", { text: "The conversation goes back. Files stay as they are." })];
  const files = rewindCost(screen, seq);
  const rows = files.map(([path, { added, removed }]) => el("li", { text: `${path}  +${added} -${removed} go back` }));
  return [
    el("p", { text: files.length > 0 ? "These changes are undone:" : "No file was changed since." }),
    files.length > 0 ? el("ul", {}, ...rows) : null,
    el("p", {
      class: "muted small",
      text: "Stays: what commands did outside the project, and anything they sent. You can put it back afterwards.",
    }),
  ].filter(Boolean);
}

/**
 * The commands that go on from what is typed, `/` and the start of a name; those that hold it
 * elsewhere come after. None once something follows the name.
 */
export function offeredFor(words, commands) {
  const start = /^\/([\w:.-]*)$/u.exec(words)?.[1].toLowerCase();
  if (start === undefined) return [];
  const begins = commands.filter(({ name }) => name.toLowerCase().startsWith(start));
  const holds = commands.filter(({ name }) => !begins.some((one) => one.name === name) && name.includes(start));
  return [...begins, ...holds].slice(0, OFFERED);
}

/** The file that is being named before the cursor: where its `@` stands, and what is typed of it. */
export function fileNamed(words, cursor) {
  const like = /(?:^|\s)@(\S*)$/u.exec(words.slice(0, cursor))?.[1];
  return like === undefined ? null : { from: cursor - like.length - 1, like };
}

/**
 * The list over the box while a command or a file is being named. The focus never leaves the box, so
 * a screen reader is told of the chosen row by `aria-activedescendant`.
 */
function createOffer({ api, session, box, changed }) {
  const node = el("ul", { class: "offer", id: "offer", role: "listbox", "aria-label": "Names", hidden: true });
  let commands = null;
  /** The file being named, while the rows are files. */
  let file = null;
  let rows = [];
  let at = 0;
  box.setAttribute("aria-controls", "offer");

  /** Asked for once, when the first `/` is typed; again after it could not be had. */
  async function load() {
    commands = [];
    try {
      commands = (await api.get(`sessions/${enc(session)}/commands`)).commands ?? [];
      draw();
    } catch {
      commands = null;
    }
  }

  /** Files for what is typed now; an answer that comes late is not drawn. */
  async function look(now) {
    file = now;
    try {
      const { files } = await api.get(`sessions/${enc(session)}/files?like=${enc(now.like)}`);
      if (file === now) show((files ?? []).map((name) => ({ name })), "@");
    } catch {
      if (file === now) close();
    }
  }

  function close() {
    file = null;
    rows = [];
    node.hidden = true;
    node.replaceChildren();
    box.removeAttribute("aria-activedescendant");
  }

  function mark() {
    for (const [n, row] of [...node.children].entries()) row.setAttribute("aria-selected", String(n === at));
    box.setAttribute("aria-activedescendant", `offer-${at}`);
  }

  function draw() {
    if (!file) show(offeredFor(box.value, commands ?? []), "/");
  }

  function show(found, sign) {
    if (found.length === 0) {
      close();
      return;
    }
    rows = found;
    at = 0;
    node.replaceChildren(
      ...rows.map(({ name, takes, about }, n) =>
        el(
          "li",
          {
            id: `offer-${n}`,
            role: "option",
            // Before the box loses the focus to it.
            on: { mousedown: (event) => (event.preventDefault(), choose(n)) },
          },
          el("b", { text: `${sign}${name}` }),
          takes ? el("span", { class: "takes", text: ` ${takes}` }) : null,
          el("span", { class: "muted", text: ` ${about ?? ""}` }),
        ),
      ),
    );
    node.hidden = false;
    mark();
  }

  function choose(n) {
    const { name } = rows[n];
    const named = file;
    close();
    if (named) {
      // Inside a folder there is more to name.
      const isFolder = name.endsWith("/");
      const put = `@${name}${isFolder ? "" : " "}`;
      const [before, after] = [box.value.slice(0, named.from), box.value.slice(named.from + named.like.length + 1)];
      box.value = before + put + after;
      box.selectionStart = named.from + put.length;
      box.selectionEnd = box.selectionStart;
    } else box.value = `/${name} `;
    changed();
    box.focus();
  }

  /** Whether one of the names stands there already. */
  const isWhole = () => rows.some(({ name }) => name === (file ? file.like : box.value.slice(1)));

  return {
    node,
    close,
    typed() {
      const named = fileNamed(box.value, box.selectionStart);
      if (named) {
        look(named);
        return;
      }
      file = null;
      if (box.value.startsWith("/") && commands === null) load();
      draw();
    },
    /** Whether the key was for the list. Enter sends a name that is typed in full. */
    key(event) {
      if (rows.length === 0) return false;
      const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
      if (step) {
        at = (at + step + rows.length) % rows.length;
        mark();
      } else if (event.key === "Escape") close();
      else if (event.key === "Tab" && !event.shiftKey) choose(at);
      else if (event.key === "Enter" && !event.shiftKey && !isWhole()) choose(at);
      else return false;
      event.preventDefault();
      return true;
    },
  };
}

/**
 * The composer of a session. `hooks`: `earlier()` and `hasEarlier()` for the
 * history before what is held. `draft` outlives the page: `{words, queue, files}`.
 */
export function createComposer({ api, session, screen, draft, hooks }) {
  const box = el("textarea", { rows: 2, "aria-label": "Message to the team", placeholder: "Say something…" });
  box.value = draft.words;
  const { node: note, say } = statusLine();
  const files = createFiles({ api, session, draft, say });
  const queued = el("div", { class: "queued" });
  const panel = el("div", { class: "rewind-panel", hidden: true });
  const offer = createOffer({
    api,
    session,
    box,
    changed() {
      draft.words = box.value;
      offer.typed();
    },
  });
  let can = null;
  let sending = false;
  let stopArmed = 0;

  function showQueue() {
    const rows = draft.queue.map((entry) => el("p", { text: `↳ queued: ${[entry.words, ...entry.files.map((file) => file.alt)].filter(Boolean).join(" · ")}` }));
    queued.replaceChildren(...rows);
  }

  /** What is said, or with `!` before it a command of your own. */
  function whatOf({ words, files: blocks }) {
    if (can?.runs && words.startsWith("!") && blocks.length === 0) {
      return { do: "run", command: words.slice(1).trim() };
    }
    const spoken = words ? [{ kind: "text", text: words }] : [];
    return { do: "say", content: [...spoken, ...blocks] };
  }

  async function drain() {
    if (sending) return;
    sending = true;
    while (draft.queue.length > 0) {
      const [entry] = draft.queue;
      try {
        const reply = await sendOrder(
          api,
          session,
          whatOf(entry),
          entry.id,
        );
        draft.queue.shift();
        say(reply?.taken === false ? "Sent. The team has not taken it yet." : "");
      } catch (error) {
        // Away: it stays queued and goes when the line is back.
        if (error.status === 0 || error.status >= 500) break;
        draft.queue.shift();
        if (!box.value) box.value = entry.words;
        files.back(entry.files);
        say(error.message, true);
      }
    }
    sending = false;
    showQueue();
  }

  async function order(what) {
    try {
      const reply = await sendOrder(api, session, what);
      say(reply?.taken === false ? "Sent. The team has not taken it yet." : "");
      return true;
    } catch (error) {
      say(error.message, true);
      return false;
    }
  }

  async function submit() {
    offer.close();
    await files.settled();
    const words = box.value.trim();
    const attached = files.taken();
    if (!words && attached.length === 0) return;
    box.value = "";
    draft.words = "";
    draft.queue.push({ id: newId(), words, files: attached });
    showQueue();
    await drain();
  }

  const send = button("Send", null, "primary");
  send.type = "submit";
  const stop = button("■ Stop", () => {
    order({ do: "stop" });
    box.focus();
  });
  const compact = button("Compact", () => {
    order({ do: "compact" });
    box.focus();
  });
  const rewind = button("⤺ Rewind", () => (panel.hidden ? listPrompts() : closePanel()));

  function closePanel() {
    panel.hidden = true;
    panel.replaceChildren();
    box.focus();
  }

  function choose(prompt) {
    const go = button(
      "Go back",
      async () => {
        closePanel();
        await order({ do: "rewind", to: prompt.seq });
      },
      "primary",
    );
    panel.replaceChildren(
      el("h3", { text: `Back to before “${prompt.words}”` }),
      ...costLines(screen, prompt.seq, can?.rewind),
      el("div", { class: "actions" }, go, button("Cancel", closePanel)),
    );
    go.focus();
  }

  /** Read back until one more of your messages shows, or the start does. */
  async function lookBack(more) {
    more.disabled = true;
    const known = prompts(screen).length;
    for (let tries = 0; tries < LOOKS && prompts(screen).length === known; tries += 1) {
      if (!(await hooks.earlier())) break;
    }
    if (!panel.hidden) listPrompts();
  }

  function listPrompts() {
    const more = hooks.hasEarlier() ? button("↑ earlier messages", () => lookBack(more), "link") : null;
    const rows = prompts(screen)
      .toReversed()
      .map((prompt) =>
        el(
          "li",
          {},
          button(prompt.words || "(no words)", () => choose(prompt), "link"),
        ),
      );
    panel.hidden = false;
    panel.replaceChildren(
      el("h3", { text: "Go back to before which message?" }),
      rows.length > 0
        ? el("ul", {}, ...rows)
        : el("p", { class: "empty", text: more ? "None of yours is in what is shown." : "Nothing was said yet." }),
      el("div", { class: "actions" }, ...[more, button("Cancel", closePanel)].filter(Boolean)),
    );
    panel.querySelector?.("button")?.focus();
  }

  box.addEventListener("input", () => {
    draft.words = box.value;
    if (can?.commands) offer.typed();
  });
  box.addEventListener("blur", offer.close);
  box.addEventListener("paste", files.given);
  box.addEventListener("keydown", (event) => {
    if (!event.isComposing && offer.key(event)) return;
    if (event.key === "Enter" && !event.shiftKey && !event.altKey && !event.isComposing) {
      event.preventDefault();
      submit();
    } else if (event.key === "Enter" && event.altKey) {
      event.preventDefault();
      box.setRangeText("\n", box.selectionStart, box.selectionEnd, "end");
      draft.words = box.value;
    } else if (event.key === "Escape") escape();
  });

  /** Esc clears the draft; with none, twice stops the turn. */
  function escape() {
    if (!panel.hidden) closePanel();
    else if (box.value) {
      box.value = "";
      draft.words = "";
    } else if (!stop.hidden) {
      if (Date.now() - stopArmed < AGAIN_MS) order({ do: "stop" });
      else {
        stopArmed = Date.now();
        say("Press Esc again to stop.");
      }
    }
  }

  /** While a question holds everything up, its own form is the only thing to send; these words are one click away. */
  const wait = el("p", { class: "muted small", text: "The team waits for the answer above." });
  const other = button(
    "Say something else",
    () => {
      isSpeaking = true;
      form.classList.toggle("held", false);
      box.focus();
    },
    "link",
  );
  let isSpeaking = false;
  const held = el("div", { class: "actions wait" }, wait, other);

  const form = el(
    "form",
    {
      class: "composer",
      on: {
        submit: (event) => {
          event.preventDefault();
          submit();
        },
        // Without this the browser opens what is dropped in place of the page.
        dragover: (event) => event.preventDefault(),
        drop: files.given,
      },
    },
    panel,
    queued,
    held,
    offer.node,
    box,
    files.node,
    files.chooser,
    el("div", { class: "actions" }, send, files.choose, stop, compact, rewind, note),
  );
  panel.addEventListener("keydown", (event) => {
    if (event.key === "Escape") closePanel();
  });
  showQueue();

  return {
    node: form,
    box,
    drain,
    /** `words` where the cursor is, set apart from what stands before them. */
    put(words) {
      const at = box.selectionStart ?? box.value.length;
      const before = box.value.slice(0, at);
      const gap = before === "" || /\s$/u.test(before) ? "" : " ";
      box.value = before + gap + words + box.value.slice(at);
      box.selectionStart = at + gap.length + words.length;
      box.selectionEnd = box.selectionStart;
      draft.words = box.value;
      box.focus();
    },
    queuedCount: () => draft.queue.length,
    /** Draw the buttons for a state and for what the harness can do. */
    update({ state, can: now, blocking = false }) {
      can = now;
      if (!blocking) isSpeaking = false;
      form.classList.toggle("held", blocking && !isSpeaking && !box.value);
      stop.hidden = !["working", "queued", "waiting"].includes(state);
      compact.hidden = !can?.compact;
      rewind.hidden = !["talk", "talk_and_files"].includes(can?.rewind);
      const hints = {
        stopped: "Continue…",
        queued: "Read when the team starts…",
        working: can?.steer === "next_turn" ? "Read after this turn…" : "Steer the team…",
      };
      box.setAttribute("placeholder", hints[state] ?? "Say something…");
      form.hidden = state === "closed";
    },
  };
}

const LEAVE = { value: "", label: "leave it" };
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/**
 * The session's options, as `GET sessions/{id}` offers them (the fields of a
 * form, each with what it is `now`), set with an order `set`. Only what was
 * changed is sent; a choice never set has "leave it" chosen.
 */
export function createSettings({ api, session }) {
  const { node: note, say } = statusLine();
  const form = el("form", { class: "answer", novalidate: true, on: { submit: (event) => set(event) } });
  const summary = el("summary");
  const node = el("details", { class: "fold settings" }, summary, form);
  let offered = null;
  let chosen = {};

  /** Send what no longer reads as it did when the form was drawn; a refusal stays on the form. */
  async function set(event) {
    event.preventDefault();
    const values = {};
    for (const { field, read, start } of controls) {
      const given = read();
      if (given === null || given === undefined || given === "" || same(given, start)) continue;
      values[field.key] = given;
    }
    if (Object.keys(values).length === 0) {
      say("Nothing was changed.");
      return;
    }
    try {
      await sendOrder(api, session, { do: "set", values });
      node.open = false;
    } catch (error) {
      say(error.message, true);
    }
  }

  function build() {
    controls = offered.map((field) => {
      const unset = chosen[field.key] === undefined;
      const alone = unset && field.is.kind === "choice" && !field.is.many;
      const told = alone ? { ...field, is: { ...field.is, options: [LEAVE, ...field.is.options] } } : field;
      const made = fieldControl(told, alone ? "" : chosen[field.key], `set-${field.key}`);
      return { field, ...made, start: made.read() };
    });
    const go = button("Set", null, "primary");
    go.type = "submit";
    form.replaceChildren(...controls.map((one) => one.node), go, note);
    say("");
  }

  let stamp = "";
  let controls = [];
  return {
    node,
    /** Drawn again only when a field changes: what is half chosen stays. */
    update(fields) {
      const now = JSON.stringify(fields ?? []);
      if (now === stamp) return;
      stamp = now;
      offered = fields ?? [];
      const set = offered.filter((field) => field.now !== undefined && field.now !== null);
      chosen = Object.fromEntries(set.map((field) => [field.key, field.now]));
      node.hidden = offered.length === 0;
      const words = Object.entries(chosen).map(([key, value]) => `${key} ${value}`);
      summary.textContent = `⚙ ${words.join(" · ") || "nothing set"}`;
      build();
    },
  };
}
