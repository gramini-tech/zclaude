// Fleet: the machines that share the accounts, what is theirs together, and the machines that ask
// to join. What the daemon says of the fleet (`GET fleet`) and of each machine (`GET machines`) is
// all there is to know; every button is one call.

import { button, el, facts, input, labelled, table } from "../dom.js";
import { agoText, dateTime } from "../format.js";
import { buttonRow, head, notice, pill, section } from "../ui.js";
import { roomText } from "./deck.js";
import { refusal, waitingFor } from "./login-panel.js";
import { signInText } from "./sign-in.js";

/** "123456" as "123 456", as the terminal of the other machine shows it. */
export const spaced = (digits) => `${String(digits).slice(0, 3)} ${String(digits).slice(3)}`;

export const acceptQuestion = (knock) =>
  `Let ${knock.label} into the fleet? It gets every login and key of it. Do it only if ${knock.label} shows ${spaced(knock.digits)} too.`;
export const leaveQuestion = (name) =>
  `Leave ${name}? This machine keeps its sessions and files, and is on no other deck any more.`;
export const removeQuestion = (label) =>
  `Take ${label} out of the fleet? No other machine talks to it from then on. Its sessions and files stay on it, and what it has read it still knows.`;
export const ERASE_QUESTION =
  "Sign out of Google and erase what the fleet has there? With all machines off, nothing can be picked up again.";

export const putOutQuestion = (called) =>
  `Put ${called} out? Its line is cut now, and it needs a code to come in again.`;

/** The machines that ask to be let in: on top of the pages that lead sessions, and of this one. */
export function knocks(fleet, actions) {
  const rows = (fleet?.knocks ?? []).map((knock) =>
    el(
      "li",
      {},
      el("b", { text: knock.label }),
      ` asks to join ${fleet.name}. Its screen has to show `,
      el("b", { text: spaced(knock.digits) }),
      " ",
      button(
        "Accept",
        async () => {
          if (await actions.confirm(acceptQuestion(knock))) actions.answerKnock(knock, true);
        },
        "primary",
      ),
      button("Refuse", () => actions.answerKnock(knock, false)),
    ),
  );
  if (rows.length === 0) return null;
  return el("div", { class: "notice", role: "alert" }, el("ul", { class: "rows" }, ...rows));
}

/** What is not as it should be, each in a sentence. */
export function troubles(fleet) {
  const files = fleet.files ?? {};
  const outside = (fleet.known_outside ?? []).filter((one) => !one.what.includes("login/"));
  return [
    fleet.fault,
    fleet.taken_out_of && `Another machine took this one out of ${fleet.taken_out_of}.`,
    fleet.waiting > 0 && "Changes made here wait for the machine that leads.",
    ...(fleet.hindered ?? []).map((why) => `Not yet here: ${why}.`),
    files.wants > 0 && `On their way here: ${files.wants} shared files, ${Math.ceil(files.bytes / 2 ** 20)} MB.`,
    ...(files.hindered ?? []).map((why) => `Not the same here: ${why}.`),
    ...(files.beside ?? []).map(
      (one) => `${one.name} was changed on two machines. What ${one.of} had is in ~/.claude/${one.file}.`,
    ),
    outside.length > 0 &&
      `${outside[0].by} was taken out and still knows ${outside.map((one) => one.what).join(", ")}. Replace them.`,
  ].filter(Boolean);
}

/** Joining, as this machine sees it: the digits to compare, or why it did not work. */
function joiningBlock({ joining }, actions) {
  if (!joining || joining.stage === "in") return null;
  if (joining.stage === "failed") return notice(`Not joined: ${joining.why}.`, "error");
  const says = joining.digits
    ? `${joining.host} shows a machine that asks to join, with six digits. Here they are ${spaced(joining.digits)}.`
    : `Asking to join ${joining.fleet}…`;
  const answers = joining.confirm
    ? buttonRow(
        button("They are the same", () => actions.confirmFleet(true), "primary"),
        button("They differ", () => actions.confirmFleet(false)),
      )
    : null;
  return el("div", { class: "notice", role: "alert" }, el("p", { text: says }), answers);
}

function machineState(one, now) {
  if (one.up) return "reached";
  return one.seen_ms ? `last seen ${agoText(one.seen_ms, now)}` : "not reached yet";
}

function noteText(note) {
  if (!note) return "";
  return [note.shared ? "others use it too" : "", note.text].filter(Boolean).join(": ");
}

function noteForm(one, view, actions) {
  const words = input(view.note.text, { autocomplete: "off", placeholder: "such as: nothing heavy in the daytime" });
  words.addEventListener("input", () => {
    view.note.text = words.value;
  });
  const shared = el("input", { type: "checkbox" });
  shared.checked = view.note.shared;
  shared.addEventListener("change", () => {
    view.note.shared = shared.checked;
  });
  const save = async (event) => {
    event.preventDefault();
    const { text, shared: isShared } = view.note;
    if (await actions.noteMachine({ machine: one.id, text, shared: isShared })) view.note = null;
    actions.changed();
  };
  const submit = button("Save", null, "primary");
  submit.type = "submit";
  return el(
    "form",
    { class: "form", on: { submit: save } },
    labelled(`What every session is told before it uses ${one.label}`, words),
    el("label", { class: "field check" }, shared, " Other people use it too"),
    buttonRow(submit),
  );
}

function machinesBlock({ fleet, machines }, view, actions, now) {
  const all = machines?.machines ?? [];
  const rows = all.map((one) => {
    const tags = [one.leads && "leads", one.me && "this one"].filter(Boolean).join(", ");
    const rule = button("Rule", () => {
      const { text = "", shared = false } = one.note ?? {};
      view.note = view.note?.of === one.id ? null : { of: one.id, text, shared };
      actions.changed();
    });
    const out = one.me
      ? null
      : button("Remove", async () => {
          if (!(await actions.confirm(removeQuestion(one.label)))) return;
          const removed = await actions.removeMachine(one);
          // It could still reach the fleet's store with the sign-in that it has.
          if (removed && fleet.copy) view.copy[fleet.copy.at].anew = true;
          actions.changed();
        });
    return [
      el("span", {}, el("b", { text: one.label }), tags ? ` (${tags})` : ""),
      machineState(one, now),
      roomText(one.is ?? {}),
      one.is?.version ?? "",
      noteText(one.note),
      el("span", {}, rule, out),
    ];
  });
  const noted = all.find((one) => one.id === view.note?.of);
  return section(
    "Machines",
    table(["Machine", "State", "Room", "Version", "Rule", ""], rows),
    noted ? noteForm(noted, view, actions) : null,
    el("p", { class: "muted" }, "From here to a machine that you reach over ssh: ", el("code", { text: "cdeck fleet add <host>" })),
  );
}

function accountsBlock(profiles, actions) {
  const rows = profiles
    .filter((one) => !one.builtin)
    .map((one) => [
      one.name,
      one.boundTo ?? (one.signedIn ? one.account : ""),
      one.loginEndsAt ? dateTime(one.loginEndsAt) : "",
      signInText(one),
      button("Open", () => actions.open("profile", one.name), one.signIn ? "primary" : ""),
    ]);
  const none = el("p", { class: "empty", text: "No account yet." });
  return section(
    "Accounts",
    el("p", { class: "muted", text: "Signed in once, on any machine, for all of them." }),
    rows.length > 0 ? table(["Account", "Is", "Login ends", "", ""], rows) : none,
    buttonRow(button("Add an account", () => actions.open("add"))),
  );
}

/** A form of text fields: `[key, label, type]`, kept in `draft`. */
function fieldsForm(fields, draft, submitLabel, send) {
  const controls = fields.map(([key, label, type = "text"]) => {
    const field = input(draft[key] ?? "", { type, autocomplete: "off" });
    field.addEventListener("input", () => {
      draft[key] = field.value;
    });
    return labelled(label, field);
  });
  const submit = button(submitLabel, null, "primary");
  submit.type = "submit";
  const go = (event) => {
    event.preventDefault();
    send();
  };
  return el("form", { class: "form", on: { submit: go } }, ...controls, buttonRow(submit));
}

export const removeKeyQuestion = (name) =>
  `Remove ${name} from every machine? Sessions that start afterwards do not have it.`;
export const removeServerQuestion = (name) => `Take the MCP server ${name} off the list of every machine?`;

/** Rows that can be removed after a question, below them a form for a new one. */
function heldBlock({ title, about, columns, rows, fields, draft, submit, keep, changed }) {
  const add = async () => {
    const values = fields.map(([key]) => [key, draft[key]?.trim() ?? ""]);
    const kept = await keep(Object.fromEntries(values));
    draft.error = kept.error;
    if (kept.ok) for (const [key] of fields) draft[key] = "";
    changed();
  };
  return section(
    title,
    el("p", { class: "muted", text: about }),
    rows.length > 0 ? table(columns, rows) : null,
    fieldsForm(fields, draft, submit, add),
    draft.error ? notice(draft.error, "error") : null,
  );
}

function keysBlock(fleet, view, actions) {
  const remove = async (name) => {
    if (await actions.confirm(removeKeyQuestion(name))) await actions.keepKey({ name });
    actions.changed();
  };
  return heldBlock({
    title: "Keys for commands",
    about:
      "Every session's commands find them as variables, on every machine, and git signs in to GitHub with GH_TOKEN. Native hides the values from the model. Claude Code and other agents run their commands themselves, so a command that prints a key shows it to them.",
    columns: ["Key", ""],
    rows: (fleet.keys ?? []).map((name) => [name, button("Remove", () => remove(name))]),
    fields: [
      ["name", "Name of the variable"],
      ["value", "Value", "password"],
    ],
    draft: view.key,
    submit: "Keep the key",
    keep: actions.keepKey,
    changed: actions.changed,
  });
}

/** What can be done about the sign-in to a server that has an address. */
function serverAnswer(one, view, actions) {
  if (one.signed === null) return "runs on the machine";
  const step = async (body) => {
    const done = await actions.serverLogin({ ...body, url: one.url });
    view.server.error = done.error;
    actions.changed();
    return done;
  };
  if (one.flow?.state === "waiting") {
    return waitingFor(one.flow, view.code, {
      send: (code) => step({ step: "code", code }),
      cancel: () => step({ step: "cancel" }),
      changed: actions.changed,
    });
  }
  const failed = one.flow?.result?.ok === false && !one.signed ? refusal(one.flow.result) : "";
  return el(
    "span",
    {},
    one.signed ? "signed in " : failed,
    one.signed
      ? button("Sign out", () => step({ step: "logout" }))
      : button("Sign in", () => step({ step: "start" })),
  );
}

function serversBlock(fleet, view, actions) {
  const remove = async (name) => {
    if (await actions.confirm(removeServerQuestion(name))) await actions.keepServer({ name });
    actions.changed();
  };
  const row = (one) => [
    one.name,
    one.is,
    serverAnswer(one, view, actions),
    button("Remove", () => remove(one.name)),
  ];
  return heldBlock({
    title: "MCP servers",
    about: "On every machine, for Native, for the Claude Code windows that cdeck starts and for other agents. One that is a program is added in a terminal: cdeck setup mcp add.",
    columns: ["Server", "Is", "Sign-in", ""],
    rows: (fleet.servers ?? []).map(row),
    fields: [
      ["name", "Name of the server"],
      ["url", "Its address"],
    ],
    draft: view.server,
    submit: "Add the server",
    keep: actions.keepServer,
    changed: actions.changed,
  });
}

/** A sign-in to Google that this page began, while it runs or after it failed. */
function signing(fleet, view, actions, order) {
  const flow = fleet.signing;
  if (flow?.state === "waiting") {
    return waitingFor(flow, view.code, {
      send: (code) => order({ step: "code", code }),
      cancel: () => order({ step: "cancel" }),
      changed: actions.changed,
    });
  }
  const isOurs = flow?.state === "done" && flow.startedAtMs === view.started;
  return isOurs && flow.result?.ok === false ? notice(refusal(flow.result), "error") : null;
}

const ADDRESS = ["address", "Address of your browser deck"];

/** The two places for the fleet's copy, by the word for each in calls. */
const PLACES = {
  drive: {
    title: "Copy in Google Drive",
    why: "The machine that leads keeps the fleet in your Google Drive, sealed, so that a new machine can pick it up when all others are off, and any machine can renew a login. cdeck sees a folder of its own there and nothing else. Nobody can reset the passphrase: keep it well.",
    fields: [],
  },
  cloud: {
    title: "Browser deck",
    why: "A browser deck leads the fleet from anywhere, and keeps its sealed copy in place of Google Drive.",
    fields: [ADDRESS],
  },
};
const ANEW =
  "Every sign-in before the new one ends, so that a machine which was taken out can do nothing there. Choose another passphrase with it.";

/** The sign-in of the fleet to the place `at`, or how its copy there stands. */
function copyBlock(at, fleet, view, actions) {
  const place = PLACES[at];
  const copy = fleet.copy?.at === at ? fleet.copy : null;
  const draft = view.copy[at];
  const order = (body) => actions.keepAt(at, body);
  const start = async () => {
    const passphrase = draft.passphrase?.trim();
    const address = draft.address?.trim();
    const begun = await order({
      step: "start",
      ...(address && { address }),
      ...(passphrase && { passphrase }),
      ...(draft.anew && { anew: true }),
    });
    draft.error = begun.error;
    if (begun.ok) {
      view.started = begun.reply.startedAtMs;
      view.signingAt = at;
      Object.assign(draft, { passphrase: "", anew: false });
    }
    actions.changed();
  };
  const asks = draft.anew || !fleet.has_passphrase;
  const fields = [
    ...(copy ? [] : place.fields),
    ...(asks ? [["passphrase", "Passphrase that opens the fleet when no machine is left", "password"]] : []),
  ];
  const hasEnded = copy?.has_ended && !draft.anew;
  const form = () => [
    hasEnded
      ? notice(`Nothing new is kept in ${copy.called} for ${copy.email}: ${copy.fault}.`, "error")
      : el("p", { class: "muted", text: draft.anew ? ANEW : place.why }),
    fieldsForm(fields, draft, "Sign in to Google", start),
    draft.error ? notice(draft.error, "error") : null,
  ];
  const stands = () => [
    facts([
      ...(copy.address ? [["Address", copy.address]] : []),
      ["Google account", copy.email],
      ["Kept", copy.kept_ms ? dateTime(copy.kept_ms) : ""],
    ]),
    copy.fault ? notice(`Not kept there: ${copy.fault}.`, "error") : null,
    buttonRow(
      button("Sign in anew", () => {
        draft.anew = true;
        actions.changed();
      }),
      button("Sign out", () => actions.keepNoMore(at, false)),
      button(
        "Sign out and erase",
        async () => {
          if (await actions.confirm(ERASE_QUESTION)) actions.keepNoMore(at, true);
        },
        "danger",
      ),
    ),
  ];
  const isHere = (view.signingAt ?? fleet.copy?.at ?? "drive") === at;
  const running = isHere ? signing(fleet, view, actions, order) : null;
  if (isHere && fleet.signing?.state === "waiting") return section(place.title, running);
  const body = !copy || draft.anew || hasEnded ? form() : stands();
  return section(place.title, running, ...body);
}

/** Whether this machine can be reached from the browser deck. */
function relayText({ up, since_ms: since, fault }, now) {
  if (up) return `reached since ${agoText(since, now)}`;
  return fault ? `not reached: ${fault}` : "not reached yet";
}

/** The key for codes, until the authenticator has shown that it holds it. */
function newCode(view, actions) {
  const { made } = view.digits;
  const shows = async () => {
    const kept = await actions.fleetCode({ key: made.key, code: view.digits.typed?.trim() ?? "" });
    view.digits = kept.ok ? {} : { made, error: kept.error };
    actions.changed();
  };
  return [
    el("p", { text: "Read it with an authenticator, then type the six digits that it shows." }),
    el("img", { class: "qr", alt: "The key as a picture", src: `data:image/svg+xml,${encodeURIComponent(made.svg)}` }),
    el("p", {}, "Or type this key: ", el("code", { text: made.key })),
    notice(
      'Google Authenticator copies its keys into your Google account unless you choose "Use Authenticator without an account". Whoever took that account would then have your digits too.',
    ),
    fieldsForm([["typed", "The six digits that it shows now"]], view.digits, "Keep this key", shows),
  ];
}

/** Who was let in at the browser deck, and the key that lets others in. */
function browsersBlock(fleet, view, actions, now) {
  const { browsers, has_code: hasCode, closed_until_ms: closed } = fleet.browsers ?? {};
  const makes = async () => {
    const made = await actions.fleetCode();
    view.digits = made.ok ? { made: made.reply } : { error: made.error };
    actions.changed();
  };
  const rows = (browsers ?? []).map((one) => [
    one.called,
    agoText(one.since_ms, now),
    one.until_ms ? `a foreign computer, until ${dateTime(one.until_ms)}` : "",
    button("Put out", async () => {
      if (await actions.confirm(putOutQuestion(one.called))) actions.removeBrowser(one);
    }),
  ]);
  const code = view.digits.made
    ? newCode(view, actions)
    : [
        hasCode ? null : el("p", { text: "No browser can be let in before your authenticator has the key for its codes." }),
        buttonRow(
          button(hasCode ? "Make another key for codes" : "Make the key for codes", makes, hasCode ? "" : "primary"),
          closed ? button("Let new browsers in again", () => actions.openBrowsers()) : null,
        ),
      ];
  return section(
    "Browsers",
    facts([["This machine", relayText(fleet.relay ?? {}, now)]]),
    closed ? notice(`Five wrong codes were typed. No new browser comes in until ${dateTime(closed)}.`, "error") : null,
    rows.length > 0
      ? table(["Browser", "Let in", "", ""], rows)
      : el("p", { class: "empty", text: "No browser was let in." }),
    ...code,
    view.digits.error ? notice(view.digits.error, "error") : null,
  );
}

/** The ways into a fleet, for a machine that is alone. */
function joinBlock(view, actions) {
  const draft = view.join;
  const join = async () => {
    const asked = await actions.joinFleet({ name: draft.name?.trim() ?? "", at: draft.at?.trim() ?? "" });
    draft.error = asked.error;
    actions.changed();
  };
  const fields = [
    ["name", "Name of the fleet"],
    ["at", "A machine of it (only where it is not found by its name)"],
  ];
  return section(
    "Join",
    el("p", {
      class: "muted",
      text: "This machine is alone. A fleet of the name is looked for on your network and among your Tailscale machines; where there is none, this machine begins it.",
    }),
    fieldsForm(fields, draft, "Join or begin", join),
    draft.error ? notice(draft.error, "error") : null,
  );
}

function pickBlock(fleet, view, actions) {
  const draft = view.pick;
  const order = (body) => actions.pick(body);
  const start = async () => {
    const address = draft.address?.trim();
    const begun = await order({ step: "start", ...(address && { address }) });
    draft.error = begun.error;
    if (begun.ok) view.started = begun.reply.startedAtMs;
    actions.changed();
  };
  const take = (one) => async () => {
    const taken = await order({ step: "take", fleet: one.id, passphrase: draft.passphrase ?? "" });
    draft.error = taken.error;
    if (taken.ok) draft.passphrase = "";
    actions.changed();
  };
  const running = signing(fleet, view, actions, order);
  const found = fleet.signing?.result?.fleets;
  const forms = (found ?? []).map((one) =>
    one.can_be_picked
      ? fieldsForm([["passphrase", `Passphrase of ${one.name}`, "password"]], draft, `Pick up ${one.name}`, take(one))
      : el("p", { text: `${one.name} has no passphrase, so only its machines open it.` }),
  );
  if (found?.length === 0) forms.push(el("p", { class: "empty", text: "No fleet is kept there." }));
  const isWaiting = fleet.signing?.state === "waiting";
  return section(
    "Pick up from Google",
    el("p", { class: "muted", text: "For when no other machine of the fleet is on: its sealed copy in your Google Drive, or at a browser deck." }),
    running,
    isWaiting || found ? null : fieldsForm([["address", "Address of your browser deck (only where the fleet was kept there)"]], draft, "Sign in to Google", start),
    ...forms,
    draft.error ? notice(draft.error, "error") : null,
  );
}

export function createFleetPage(actions) {
  const view = {
    note: null,
    started: null,
    code: { value: "", error: "" },
    copy: { drive: {}, cloud: {} },
    /** Where this page began a sign-in. */
    signingAt: null,
    digits: {},
    join: {},
    pick: {},
    key: {},
    server: {},
  };
  return {
    render(data, { now } = {}) {
      const { fleet } = data;
      if (!fleet) return el("section", {}, head("Fleet"), el("p", { class: "empty", text: "Reading the fleet..." }));
      const isAlone = (fleet.machines ?? 1) < 2;
      const leader = (data.machines?.machines ?? []).find((one) => one.leads);
      const pills = [
        fleet.name ? pill("fleet", fleet.name, isAlone ? "" : "ok") : null,
        pill("machines", isAlone ? "this one alone" : String(fleet.machines)),
        leader && !isAlone ? pill("leads", leader.label) : null,
      ];
      const leave = button(
        "Leave the fleet",
        async () => {
          if (await actions.confirm(leaveQuestion(fleet.name))) actions.leaveFleet();
        },
        "danger",
      );
      return el(
        "section",
        {},
        head("Fleet", el("div", { class: "pills" }, ...pills)),
        joiningBlock(fleet, actions),
        ...troubles(fleet).map((text) => notice(text, "error")),
        machinesBlock(data, view, actions, now),
        accountsBlock(data.profiles ?? [], actions),
        keysBlock(fleet, view, actions),
        serversBlock(fleet, view, actions),
        isAlone ? joinBlock(view, actions) : null,
        // Both sign in to the same Google by the same flow; picking up ends with the fleets it found.
        isAlone && !fleet.copy ? pickBlock(fleet, view, actions) : null,
        // A fleet is kept in one place: at a browser deck it has no copy in Drive.
        fleet.copy?.at === "cloud" ? null : copyBlock("drive", fleet, view, actions),
        copyBlock("cloud", fleet, view, actions),
        fleet.copy?.at === "cloud" ? browsersBlock(fleet, view, actions, now) : null,
        isAlone ? null : buttonRow(leave),
      );
    },
  };
}
