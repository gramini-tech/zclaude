// Settings, "Phones and notices": whether this browser is told when a team
// needs you, and which devices are signed in to stay.

import { button, el, statusLine, table } from "../dom.js";
import { agoText } from "../format.js";
import { buttonRow, notice, section } from "../ui.js";
import { turnOff, turnOn, whyNot } from "../notices.js";

export const FINISHED = "Also when a team has finished and stood still for 10 minutes";

const signOutQuestion = (name) => `Sign ${name} out? It needs a new code from \`cdeck setup phone\` to come back.`;

function tellsText(one) {
  if (one.fault) return `last notice did not arrive: ${one.fault}`;
  if (!one.notices) return "nothing";
  return one.finished ? "questions, failures, finished teams" : "questions, failures";
}

/** `browser` is what the page runs in; a test gives its own. */
export function createDevices(actions, browser = globalThis) {
  const { node: note, say } = statusLine();
  const draft = { finished: undefined };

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
    const on = () =>
      run(() => turnOn(actions.api, { key: devices.key, finished: finished.checked }, browser), "asking…");
    finished.addEventListener("change", () => {
      draft.finished = finished.checked;
      if (me?.notices) on();
    });
    const told = me?.notices
      ? button("Stop telling me here", () => run(() => turnOff(actions.api, browser), "stopping…"))
      : button("Tell me here when a team needs me", on, "primary");
    return el("div", {}, el("label", { class: "field check" }, finished, ` ${FINISHED}`), buttonRow(told));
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
          text: "A question that waits for more than half a minute and a team that fails are told to every browser that you turn on here, also while this page is closed. The words are encrypted for that browser.",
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
