// Settings: the permission mode and the kill switch, the renewal schedule, the
// shims, the editor item, and whether the daemon listens on the LAN. The model
// context windows live on the Router page.

import { button, el, facts, labelled, select, table } from "../dom.js";
import { dateTime } from "../format.js";
import { buttonRow, head, link, notice, pill, section } from "../ui.js";
import { createDevices } from "./devices.js";
import { killSwitch, modeForm } from "./router.js";

export const SHIMS_OFF_QUESTION =
  "Remove the shims? Plain `claude` is Claude Code's own again in new terminals, and updates leave the shims out until you install them again.";
export const EDITOR_OFF_QUESTION =
  "Remove the cdeck item from your editors? Claude Code there goes back to its own login.";
export const RENEWAL_OFF_QUESTION = "Remove the renewal schedule? The daemon still renews your logins every hour while it runs.";
export const RESTART_QUESTION =
  "Restart the daemon? Sessions routed through it reconnect, and this page's session ends: open it again with `cdeck open`.";

/** The renewal schedule as a sentence. */
export function renewalLine(renewal) {
  const schedule = renewal?.schedule;
  if (!schedule?.installed) return "The daemon renews your logins every hour.";
  const loaded = schedule.loaded === false ? ", but it is not loaded" : "";
  const stale = schedule.current === false ? " Its definition is out of date; installing it again rewrites it." : "";
  return `The daemon renews your logins every hour. For when it is down there is a job of ${schedule.mechanism}${schedule.since ? ` since ${dateTime(schedule.since)}` : ""}${loaded}.${stale}`;
}

function renewalBlock(data, actions) {
  const renewal = data.setup?.renewal;
  if (!renewal) return section("Renewal", el("p", { class: "empty", text: "Reading the schedule..." }));
  const quarantined = Object.keys(renewal.quarantined ?? {});
  const problems = renewal.problems ?? [];
  const installed = renewal.schedule?.installed;
  const buttons = [
    button(installed ? "Install again" : "Install the schedule", () => actions.renewalOn(), "primary"),
    installed
      ? button("Remove", async () => {
          if (await actions.confirm(RENEWAL_OFF_QUESTION)) actions.renewalOff();
        })
      : null,
    button("Renew now", () => actions.renewNow()),
  ];
  return section(
    "Renewal",
    el("p", { class: "muted", text: renewalLine(renewal) }),
    facts([
      ["Last run", renewal.lastRun ? dateTime(renewal.lastRun) : ""],
      ["Quarantined", quarantined.join(", ")],
    ]),
    problems.length > 0 ? notice(problems.join(" "), "error") : null,
    buttonRow(...buttons),
  );
}

function shimsBlock(data, actions) {
  const { shims } = data;
  if (!shims) return section("Shims", el("p", { class: "empty", text: "Reading the shims..." }));
  const state = pill("shims", shims.installed ? "installed" : "not installed", shims.installed ? "ok" : "warn");
  const off = button("Remove", async () => {
    if (await actions.confirm(SHIMS_OFF_QUESTION)) actions.shimsOff();
  });
  return section(
    "Shims",
    el("p", {}, state),
    el("p", {
      class: "muted",
      text: "The shims make plain `claude` (in terminals and editors) start through cdeck.",
    }),
    facts([
      ["Folder", shims.dir],
      ["Wrapper", shims.wrapper],
      ["On PATH", shims.installed ? (shims.onPath ? "yes" : "no: open a new terminal") : ""],
    ]),
    buttonRow(
      button(shims.installed ? "Install again" : "Install the shims", () => actions.shimsOn(), "primary"),
      shims.installed ? off : null,
    ),
  );
}

function editorBlock(data, actions) {
  const { editor } = data;
  if (!editor) return section("Editor item", el("p", { class: "empty", text: "Asking the editors..." }));
  const rows = (editor.editors ?? []).map((one) => [one.label, one.state, one.bin ?? ""]);
  const list =
    rows.length > 0
      ? table(["Editor", "State", "Command"], rows)
      : el("p", { class: "empty", text: "No editor was found." });
  const off = button("Remove", async () => {
    if (await actions.confirm(EDITOR_OFF_QUESTION)) actions.editorOff();
  });
  return section(
    "Editor item",
    el("p", {
      class: "muted",
      text: `The status bar item and its menu, ${editor.extension ?? "the extension"} ${editor.packaged ?? ""}.`,
    }),
    list,
    buttonRow(
      button("Install in my editors", () => actions.editorOn(), "primary"),
      off,
    ),
  );
}

function listenBlock(data, actions, draft) {
  const { listen } = data;
  if (!listen) return section("Network", el("p", { class: "empty", text: "Reading the setting..." }));
  const choice = select(
    [
      ["all", "Every interface: other machines on the LAN or VPN can reach it with the router token"],
      ["local", "This machine only"],
    ],
    draft.listen ?? listen.listen,
  );
  choice.addEventListener("change", () => {
    draft.listen = choice.value;
  });
  const save = button("Save", () => actions.setListen(choice.value), "primary");
  const restart = button("Restart the daemon", async () => {
    if (await actions.confirm(RESTART_QUESTION)) actions.restartDaemon();
  });
  return section(
    "Network",
    el("p", {
      class: "muted",
      text: "The daemon binds once, so a change applies when it restarts. If it is not running as a service, restart it by hand.",
    }),
    buttonRow(labelled("Listen on", choice), save, restart),
  );
}

export function createSettingsPage(actions) {
  const draft = {};
  const devices = createDevices(actions);
  return {
    render(data, { now } = {}) {
      const routerLink = el(
        "p",
        { class: "muted" },
        "The context window of each model is set on the ",
        link("Router page", "router"),
        ".",
      );
      return el(
        "section",
        {},
        head("Settings"),
        modeForm(data.mode, actions),
        killSwitch(data.overview, actions),
        devices.render(data.devices, now),
        renewalBlock(data, actions),
        shimsBlock(data, actions),
        editorBlock(data, actions),
        listenBlock(data, actions, draft),
        section("Models", routerLink),
      );
    },
  };
}
