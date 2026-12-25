// Where you type to a team: send, stop, compact and rewind. What could not be
// sent while the line was down waits here and goes under the same id, so that
// it is said once. Only what the harness can do is drawn.

import { newId, sendOrder } from "../api.js";
import { fieldControl } from "../asks.js";
import { button, el } from "../dom.js";
import { rewindCost, prompts } from "../reading.js";

/** How long a second Esc counts as meaning it. */
const AGAIN_MS = 2000;

/** What going back would do, in lines, before it is done. */
function costLines(events, seq, rewind) {
  if (rewind !== "talk_and_files") return [el("p", { text: "The conversation goes back. Files stay as they are." })];
  const files = rewindCost(events, seq);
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
 * The composer of a session. `hooks`: `answering()` (an ask that Send answers,
 * or null), `answer(ask, words)`. `draft` outlives the page: `{words, queue}`.
 */
export function createComposer({ api, session, reading, draft, hooks }) {
  const box = el("textarea", { rows: 2, "aria-label": "Message to the team", placeholder: "Say something…" });
  box.value = draft.words;
  const note = el("p", { class: "muted small", role: "status" });
  const queued = el("div", { class: "queued" });
  const panel = el("div", { class: "rewind-panel", hidden: true });
  let can = null;
  let sending = false;
  let stopArmed = 0;

  const say = (words) => {
    note.textContent = words;
  };

  function showQueue() {
    const rows = draft.queue.map((entry) => el("p", { text: `↳ queued: ${entry.words}` }));
    queued.replaceChildren(...rows);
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
          { do: "say", content: [{ kind: "text", text: entry.words }] },
          entry.id,
        );
        draft.queue.shift();
        say(reply?.taken === false ? "Sent. The team has not taken it yet." : "");
      } catch (error) {
        // Away: it stays queued and goes when the line is back.
        if (error.status === 0 || error.status >= 500) break;
        draft.queue.shift();
        if (!box.value) box.value = entry.words;
        say(error.message);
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
      say(error.message);
      return false;
    }
  }

  async function submit() {
    const words = box.value.trim();
    if (!words) return;
    box.value = "";
    draft.words = "";
    const ask = hooks.answering();
    if (ask) {
      const done = await hooks.answer(ask, words);
      say(done.ok ? "Answered." : done.error);
      if (!done.ok && !box.value) box.value = words;
      return;
    }
    draft.queue.push({ id: newId(), words });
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
      ...costLines(reading.events, prompt.seq, can?.rewind),
      el("div", { class: "actions" }, go, button("Cancel", closePanel)),
    );
    go.focus();
  }

  function listPrompts() {
    const rows = prompts(reading.events)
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
      rows.length > 0 ? el("ul", {}, ...rows) : el("p", { class: "empty", text: "Nothing was said yet." }),
      button("Cancel", closePanel),
    );
    panel.querySelector?.("button")?.focus();
  }

  box.addEventListener("input", () => {
    draft.words = box.value;
  });
  box.addEventListener("keydown", (event) => {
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

  const form = el(
    "form",
    {
      class: "composer",
      on: {
        submit: (event) => {
          event.preventDefault();
          submit();
        },
      },
    },
    panel,
    queued,
    box,
    el("div", { class: "actions" }, send, stop, compact, rewind, note),
  );
  panel.addEventListener("keydown", (event) => {
    if (event.key === "Escape") closePanel();
  });
  showQueue();

  return {
    node: form,
    box,
    drain,
    queuedCount: () => draft.queue.length,
    /** Draw the buttons for a state and for what the harness can do. */
    update({ state, can: now, answering }) {
      can = now;
      stop.hidden = !["working", "queued", "waiting"].includes(state);
      compact.hidden = !can?.compact;
      rewind.hidden = !["talk", "talk_and_files"].includes(can?.rewind);
      const hints = {
        stopped: "Continue…",
        queued: "Read when the team starts…",
        working: can?.steer === "next_turn" ? "Read after this turn…" : "Steer the team…",
      };
      const hint = answering ? "Your answer (Enter sends it)" : (hints[state] ?? "Say something…");
      box.setAttribute("placeholder", hint);
      form.hidden = state === "closed";
    },
  };
}

const LEAVE = { value: "", label: "leave it" };
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/**
 * The session's options, as `GET sessions/{id}` offers them (the fields of a
 * form), set with an order `set`. What each is now comes from the log. Only
 * what was changed is sent; a choice never set has "leave it" chosen.
 */
export function createSettings({ api, session }) {
  const note = el("p", { class: "refused", role: "status" });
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
      note.textContent = "Nothing was changed.";
      return;
    }
    try {
      await sendOrder(api, session, { do: "set", values });
      node.open = false;
    } catch (error) {
      note.textContent = error.message;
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
    note.textContent = "";
  }

  let stamp = "";
  let controls = [];
  return {
    node,
    /** `fields` from the daemon, `values` from the log; redrawn only when either changes. */
    update(fields, values) {
      const now = JSON.stringify([fields, values]);
      if (now === stamp) return;
      stamp = now;
      offered = fields ?? [];
      chosen = values ?? {};
      node.hidden = offered.length === 0;
      const words = Object.entries(chosen).map(([key, value]) => `${key} ${value}`);
      summary.textContent = `⚙ ${words.join(" · ") || "nothing set"}`;
      build();
    },
  };
}
