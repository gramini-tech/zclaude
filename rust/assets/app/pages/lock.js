// Locking an account: taking it out of contention while someone uses it
// elsewhere (the web, Claude Desktop), or showing why cdeck has set it aside
// itself (a login that expired, errors, a quarantined login). The daemon owns
// the lock; this module words it and offers the toggle.

import { button, el, input, labelled, select } from "../dom.js";
import { clock, inText, rightNow } from "../format.js";
import { buttonRow } from "../ui.js";

export const PADLOCK = "\u{1F512}";

const HOUR = 3_600_000;
/** Tomorrow's lock ends at this local hour. */
const TOMORROW_HOUR = 6;

/** Milliseconds from `now` to tomorrow morning, local time. */
export function untilTomorrow(now = rightNow()) {
  const next = new Date(now);
  next.setDate(next.getDate() + 1);
  next.setHours(TOMORROW_HOUR, 0, 0, 0);
  return next.getTime() - now;
}

/** The durations the lock form offers, as `[value, label]`; `forMs` turns a value into the request's `forMs` (null: until unlocked). */
export function durations(now = rightNow()) {
  const morning = clock(now + untilTomorrow(now));
  return [
    ["forever", "Until I unlock it"],
    ["1h", "1 hour"],
    ["4h", "4 hours"],
    ["tomorrow", `Until tomorrow (${morning})`],
  ];
}

export function forMs(choice, now = rightNow()) {
  if (choice === "1h") return HOUR;
  if (choice === "4h") return 4 * HOUR;
  if (choice === "tomorrow") return untilTomorrow(now);
  return null;
}

function when(until, now) {
  return until ? `until ${clock(until)} (${inText(until, now)})` : "";
}

/**
 * What a lock says, in plain words, by who set it: `manual` (you), `auth` (the
 * login expired or was refused), `penalty` (errors made the router set it
 * aside) or `quarantine` (the renewal found the login unusable).
 */
export function lockText(locked, now = rightNow()) {
  if (!locked) return "";
  const note = locked.why ? ` (${locked.why})` : "";
  const until = when(locked.until, now);
  switch (locked.source) {
    case "auth":
      return `Locked: ${locked.why ?? "login expired"}. It comes back when it is signed in again${until ? `, or ${until}` : ""}.`;
    case "penalty":
      return `Sitting out after errors${until ? ` ${until}` : ""}${locked.why ? `: ${locked.why}` : ""}.`;
    case "quarantine":
      return `Quarantined: ${locked.why ?? "the renewal found this login unusable"}. It comes back when it is signed in again.`;
    default:
      return `Locked by you${note}, ${until || "until you unlock it"}.`;
  }
}

/** What the unlock asks, naming the account. */
export function unlockQuestion(name) {
  return `Unlock "${name}"? It goes back into contention, and new work can be placed on it.`;
}

/** The note a lock was given, as the request sends it (nothing when blank). */
export function lockBody(choice, why, now = rightNow()) {
  const body = {};
  const ms = forMs(choice, now);
  if (ms !== null) body.forMs = ms;
  const note = why.trim();
  if (note) body.why = note;
  return body;
}

/**
 * The lock toggle for accounts: one instance per page, which remembers which
 * account's form is open and what was typed. `controls(account, now)` is the
 * padlock line and the buttons to put in an account's card or header.
 */
export function createLockUi(actions) {
  const view = { open: "", choice: "forever", why: "" };

  function form(name, now) {
    const choice = select(durations(now), view.choice);
    choice.addEventListener("change", () => {
      view.choice = choice.value;
    });
    const why = input(view.why, { placeholder: "why (optional)", maxlength: "200" });
    why.addEventListener("input", () => {
      view.why = why.value;
    });
    const submit = (event) => {
      event.preventDefault();
      const body = lockBody(view.choice, view.why, rightNow());
      view.open = "";
      view.why = "";
      actions.lock(name, body);
    };
    const save = button("Lock", null, "primary");
    save.type = "submit";
    const cancel = button("Cancel", () => {
      view.open = "";
      actions.changed();
    });
    return el(
      "form",
      { class: "form lock-form", on: { submit } },
      labelled("For", choice),
      labelled("Note", why),
      buttonRow(save, cancel),
    );
  }

  function controls(account, now = rightNow()) {
    const { name, locked } = account;
    const parts = locked
      ? [el("p", { class: `lock ${locked.source ?? "manual"}`, text: `${PADLOCK} ${lockText(locked, now)}` })]
      : [];
    const mine = locked && (locked.source ?? "manual") === "manual";
    if (mine) {
      const unlock = async () => {
        if (await actions.confirm(unlockQuestion(name))) actions.unlock(name);
      };
      parts.push(buttonRow(button("Unlock", unlock)));
    } else if (!locked) {
      const open = () => {
        view.open = name;
        actions.changed();
      };
      parts.push(view.open === name ? form(name, now) : buttonRow(button("Lock", open)));
    }
    return el("div", { class: "lock-controls" }, ...parts);
  }

  return { controls, view };
}
