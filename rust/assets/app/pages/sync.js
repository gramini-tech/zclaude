// Sync: whether this machine syncs its profiles through the owner's Drive, the
// other machines, the join requests waiting for approval, a round now, and
// leaving. Turning sync on signs in with Google, which needs a terminal or the
// editor's command, so the page says how instead of faking it.

import { button, el, facts, shown, table } from "../dom.js";
import { dateTime } from "../format.js";
import { buttonRow, head, notice, pill, section } from "../ui.js";

export const TURN_ON = "cdeck sync on";

/** What turning sync off asks, naming the machine. */
export function offQuestion(label) {
  return `Stop syncing on "${label}"? This machine leaves the vault and forgets its sign-in. Its profiles stay here; other machines keep theirs.`;
}

/** What approving asks, naming the machine and the code it shows. */
export function approveQuestion(request) {
  const code = request.code ? ` showing the code ${request.code}` : "";
  return `Approve "${request.label ?? request.machine}"${code}? It receives the vault key and can read every synced profile. Approve only a machine you just set up.`;
}

export function denyQuestion(request) {
  return `Deny the join request from "${request.label ?? request.machine}"? It has to ask again to join.`;
}

function requestRows(requests, actions) {
  return requests.map((request) => {
    const approve = button(
      "Approve",
      async () => {
        if (await actions.confirm(approveQuestion(request))) actions.approve(request);
      },
      "primary",
    );
    const deny = button("Deny", async () => {
      if (await actions.confirm(denyQuestion(request))) actions.deny(request);
    });
    return [
      request.label ?? request.machine,
      request.code ?? "",
      request.at ? dateTime(request.at) : "",
      el("span", {}, approve, deny),
    ];
  });
}

function machineRows(machines) {
  return machines.map((machine) => [
    machine.label ?? machine.machine ?? "",
    machine.machine ?? "",
    machine.lastSeen ? dateTime(machine.lastSeen) : "",
  ]);
}

function offView() {
  const how = el("p", { class: "muted" });
  how.append(
    "Turning it on signs in with Google and creates or joins the vault, so it runs in a terminal: ",
    el("code", { text: TURN_ON }),
    '. The editor\'s command "cdeck: Sync profiles with your other machines" does the same.',
  );
  return [el("p", { text: "Sync is off on this machine." }), how];
}

function machineBlock(sync, actions) {
  const label = sync.machine?.label ?? "this machine";
  const off = button(
    "Turn sync off",
    async () => {
      if (await actions.confirm(offQuestion(label))) actions.syncOff();
    },
    "danger",
  );
  const conflicts = sync.conflicts ?? [];
  const lastSync = sync.lastSync ? dateTime(sync.lastSync) : "never";
  const rows = [
    ["Machine", label],
    ["Signed in as", sync.email],
    ["State", sync.state],
    ["Last sync", lastSync],
    ["Keys applied", String(sync.keys ?? 0)],
    ["Waiting to send", shown(sync.pending)],
  ];
  return section(
    "This machine",
    facts(rows),
    sync.lastError ? notice(sync.lastError, "error") : null,
    conflicts.length > 0 ? notice(`Conflicts: ${shown(conflicts)}`, "error") : null,
    buttonRow(
      button("Sync now", () => actions.syncNow(), "primary"),
      off,
    ),
  );
}

function requestsBlock(sync, actions) {
  const requests = sync.requests ?? [];
  const body =
    requests.length === 0
      ? el("p", { class: "empty", text: "No machine is asking to join." })
      : table(["Machine", "Code", "Asked", ""], requestRows(requests, actions));
  return section("Join requests", sync.requestsError ? notice(sync.requestsError, "error") : null, body);
}

function machinesBlock(sync) {
  const machines = sync.machines ?? [];
  const body =
    machines.length === 0
      ? el("p", { class: "empty", text: "No other machine is syncing." })
      : table(["Name", "Machine", "Last seen"], machineRows(machines));
  return section("Other machines", body);
}

export function createSyncPage(actions) {
  return {
    render(data) {
      const { sync } = data;
      if (!sync)
        return el("section", {}, head("Sync"), el("p", { class: "empty", text: "Reading the sync record..." }));
      const tone = sync.enabled ? "ok" : "warn";
      const title = head("Sync", el("div", { class: "pills" }, pill("sync", sync.enabled ? "on" : "off", tone)));
      if (!sync.enabled) {
        const lastError = sync.lastError ? notice(sync.lastError, "error") : null;
        return el("section", {}, title, section("This machine", ...offView(), lastError));
      }
      return el("section", {}, title, machineBlock(sync, actions), requestsBlock(sync, actions), machinesBlock(sync));
    },
  };
}
