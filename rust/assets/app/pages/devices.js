// Settings, "Phones and notices": whether this browser is told when a team
// needs you, and which devices are signed in to stay.

import { button, el, statusLine, table } from "../dom.js";
import { agoText } from "../format.js";
import { buttonRow, notice, section } from "../ui.js";
import { clockOffset, turnOff, turnOn, whyNot } from "../notices.js";

export const FINISHED = "Also when a team has finished and stood still for 10 minutes";

const NIGHT = { from: 22 * 60, to: 7 * 60 };

const two = (number) => String(number).padStart(2, "0");
const clock = (minutes) => `${two(Math.floor(minutes / 60))}:${two(minutes % 60)}`;

/** Minutes from midnight, of what a field for a time holds; `other` where it holds none. */
function minutesOf(text, other) {
  const [hours, minutes] = text.split(":").map(Number);
  return Number.isInteger(hours) && Number.isInteger(minutes) ? hours * 60 + minutes : other;
}

const signOutQuestion = (name) => `Sign ${name} out? It needs a new code from \`cdeck setup phone\` to come back.`;

function tellsText(one) {
  if (one.fault) return `last notice did not arrive: ${one.fault}`;
  if (!one.notices) return "nothing";
  const what = one.finished ? "questions, failures, finished teams" : "questions, failures";
  return one.quiet ? `${what}; quiet from ${clock(one.quiet.from)} to ${clock(one.quiet.to)}` : what;
}

/** The hours in which this browser is told nothing: `held()` is null without any. */
function quietHours(quiet) {
  const isOn = el("input", { type: "checkbox" });
  isOn.checked = Boolean(quiet);
  const field = (label, minutes) => {
    const input = el("input", { type: "time", "aria-label": label });
    input.value = clock(minutes);
    return input;
  };
  const from = field("Quiet from", (quiet ?? NIGHT).from);
  const to = field("Quiet to", (quiet ?? NIGHT).to);
  const held = () =>
    isOn.checked
      ? { from: minutesOf(from.value, NIGHT.from), to: minutesOf(to.value, NIGHT.to), offset: clockOffset() }
      : null;
  const node = el(
    "div",
    { class: "field check" },
    el("label", {}, isOn, " Quiet from "),
    from,
    " to ",
    to,
    ". What still waits then is told after it.",
  );
  return { node, held, inputs: [isOn, from, to] };
}

/** `browser` is what the page runs in; a test gives its own. */
export function createDevices(actions, browser = globalThis) {
  const { node: note, say } = statusLine();
  const draft = { finished: undefined, quiet: undefined };

  async function run(what, words) {
    say(words);
    try {
      await what();
      say("");
    } catch (error) {
      say(error.message, true);
    }
    await actions.readDevices();
  }

  function here(devices, me) {
    const why = whyNot(browser);
    if (why && !me?.notices) return el("p", { class: "muted", text: why });
    const finished = el("input", { type: "checkbox" });
    finished.checked = draft.finished ?? (me?.notices ? me.finished : true);
    const quiet = quietHours(draft.quiet === undefined ? me?.quiet : draft.quiet);
    const on = () => {
      const wanted = { key: devices.key, finished: finished.checked, quiet: quiet.held() };
      return run(() => turnOn(actions.api, wanted, browser), "asking…");
    };
    for (const input of [finished, ...quiet.inputs]) {
      input.addEventListener("change", () => {
        draft.finished = finished.checked;
        draft.quiet = quiet.held();
        if (me?.notices) on();
      });
    }
    const told = me?.notices
      ? button("Stop telling me here", () => run(() => turnOff(actions.api, browser), "stopping…"))
      : button("Tell me here when a team needs me", on, "primary");
    return el(
      "div",
      {},
      el("label", { class: "field check" }, finished, ` ${FINISHED}`),
      quiet.node,
      buttonRow(told),
    );
  }

  return {
    render(devices, now) {
      const title = "Phones and notices";
      if (!devices) return section(title, el("p", { class: "empty", text: "Reading the devices..." }));
      const all = devices.devices ?? [];
      const me = all.find((one) => one.me);
      const rows = all.map((one) => [
        one.me ? `${one.name} (this one)` : one.name,
        agoText(one.seen_ms, now),
        tellsText(one),
        button("Sign out", async () => {
          if (await actions.confirm(signOutQuestion(one.name))) actions.signOut(one.name);
        }),
      ]);
      const broken = me?.fault ? notice(`The last notice did not arrive here: ${me.fault}.`, "error") : null;
      return section(
        title,
        el("p", {
          class: "muted",
          text: "A question that waits for more than half a minute and a team that fails are told to every browser that you turn on here, also while this page is closed, once you have been away from every screen of cdeck for a minute. The words are encrypted for that browser.",
        }),
        broken,
        here(devices, me),
        note,
        rows.length > 0 ? table(["Device", "Seen", "Is told of", ""], rows) : null,
        el("p", { class: "muted" }, "Add a phone with ", el("code", { text: "cdeck setup phone" }), "."),
      );
    },
  };
}
