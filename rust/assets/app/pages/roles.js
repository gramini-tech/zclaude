// Roles: what each profile does (master, researcher, coding, documentation), how
// routing uses them (failover or balance), which role each kind of subagent
// goes to, and the order masters are tried in when two are equally urgent. Every
// change is one `PUT roles`; the daemon answers the whole picture and announces
// it, so this page and the extension's menu follow.

import { button, el, input, labelled, select, table } from "../dom.js";
import { buttonRow, head, notice, pill, section } from "../ui.js";

/** What each mode does, as the daemon's own `cdeck account roles` words it. */
export const MODE_TEXT = {
  failover: "one master does all of a session's work; the next most urgent master takes over when it is spent",
  balance:
    "the main agent stays on masters; each subagent goes to the most urgent profile holding its role, a master last",
};

/** What switching the mode asks, naming both modes and what changes. */
export function modeQuestion(from, to) {
  return `Switch routing from ${from} to ${to}? Now: ${MODE_TEXT[to]}. Before: ${MODE_TEXT[from]}. It applies from the next request, in every running session.`;
}

/** What a profile with no role does, as the daemon treats it. */
export function unassignedText(provider) {
  return provider === "anthropic"
    ? "none: acts as a master, as before roles"
    : "none: an alternate where the route table sends it";
}

/** A profile's roles with `role` switched on or off, for the write. */
export function toggled(profile, role) {
  const held = new Set(profile.roles);
  if (held.has(role)) held.delete(role);
  else held.add(role);
  return [...held];
}

/** The chain with the entry at `at` moved by `by` places (or the same chain when it cannot move). */
export function moved(chain, at, by) {
  const to = at + by;
  if (to < 0 || to >= chain.length) return chain;
  const next = [...chain];
  const held = next[at];
  next[at] = next[to];
  next[to] = held;
  return next;
}

/** One write; a refusal is kept under `where` (a row's name, or "page") and shown there, and the page redraws. */
async function save({ actions, view }, where, body, line) {
  const done = await actions.setRoles(body, line);
  view.error = done.ok ? null : { name: where, text: done.error };
  actions.changed();
  return done;
}

function modeBlock(roles, page) {
  const { actions, view } = page;
  const current = roles.mode;
  const choice = select(
    roles.modes.map((mode) => [mode, mode]),
    view.mode ?? current,
  );
  choice.addEventListener("change", () => {
    view.mode = choice.value;
  });
  const apply = async () => {
    const to = choice.value;
    if (to === current) return;
    if (await actions.confirm(modeQuestion(current, to))) save(page, "page", { mode: to }, () => `Routing is ${to}.`);
  };
  return section(
    "Mode",
    el("p", { class: "muted", text: MODE_TEXT[current] ?? "" }),
    buttonRow(labelled("Mode", choice), button("Set mode", apply, "primary")),
  );
}

function profileCells(profile, roles, page) {
  const { view } = page;
  const boxes = roles.roles.map((role) => {
    const box = el("input", { type: "checkbox", "aria-label": `${profile.name}: ${role}` });
    box.checked = (profile.roles ?? []).includes(role);
    // A server of your own never runs a main session.
    box.disabled = role === "master" && !profile.mainSession;
    if (box.disabled) box.setAttribute("title", "A local model server cannot run a main session.");
    box.addEventListener("change", () => {
      const body = { profiles: { [profile.name]: toggled(profile, role) } };
      save(page, profile.name, body, () => `${profile.name}: roles saved.`);
    });
    return box;
  });
  const note = profile.assigned ? "" : unassignedText(profile.provider);
  const refused = view.error?.name === profile.name ? el("span", { class: "refused", text: view.error.text }) : null;
  return [el("b", { text: profile.name }), ...boxes, el("span", { class: "muted" }, note, refused)];
}

function gridBlock(roles, page) {
  const rows = roles.profiles.map((profile) => profileCells(profile, roles, page));
  const body =
    rows.length === 0
      ? el("p", { class: "empty", text: "No profile yet. Add one on the Profiles page." })
      : table(["Profile", ...roles.roles, ""], rows);
  return section(
    "Profiles",
    el("p", { class: "muted", text: "A master plays every role and is the only one that runs a main session." }),
    roles.inUse
      ? null
      : notice("No profile has a role yet, so routing behaves as before roles: every Anthropic login is a master."),
    body,
  );
}

function agentRows(roles, page) {
  const { view } = page;
  const own = roles.ownAgents ?? {};
  const kinds = new Set((roles.kinds ?? []).map((one) => one.kind));
  return Object.entries(roles.agents)
    .filter(([agent]) => !kinds.has(agent))
    .toSorted(([a], [b]) => a.localeCompare(b))
    .map(([agent, role]) => {
      const choice = select(
        roles.roles.map((one) => [one, one]),
        role,
      );
      choice.setAttribute("aria-label", `${agent} goes to`);
      choice.addEventListener("change", () => {
        save(page, agent, { agents: { [agent]: choice.value } }, () => `${agent} goes to ${choice.value}.`);
      });
      const mine = Object.hasOwn(own, agent);
      const reset = mine
        ? button("Remove my entry", () =>
            save(page, agent, { agents: { [agent]: null } }, () => `${agent} is back to its default.`),
          )
        : null;
      const refused = view.error?.name === agent ? el("span", { class: "refused", text: view.error.text }) : null;
      return [agent, choice, el("span", { class: "muted" }, mine ? "yours" : "built in", reset, refused)];
    });
}

function addAgentForm(roles, page) {
  const { actions, view } = page;
  const type = input(view.agent, { placeholder: "subagent type, as Claude Code names it" });
  type.addEventListener("input", () => {
    view.agent = type.value;
  });
  const role = select(
    roles.roles.map((one) => [one, one]),
    view.agentRole,
  );
  role.addEventListener("change", () => {
    view.agentRole = role.value;
  });
  const submit = async (event) => {
    event.preventDefault();
    const name = view.agent.trim();
    if (!name) return;
    const done = await save(
      page,
      "add",
      { agents: { [name]: view.agentRole } },
      () => `${name} goes to ${view.agentRole}.`,
    );
    if (done.ok) view.agent = "";
    actions.changed();
  };
  const add = button("Add", null, "primary");
  add.type = "submit";
  return el(
    "form",
    { class: "form", on: { submit } },
    labelled("Type", type),
    labelled("Goes to", role),
    buttonRow(add),
    view.error?.name === "add" ? notice(view.error.text, "error") : null,
  );
}

/** A choice whose first entry is what cdeck does without one. */
function choiceOf(label, options, value, isOwn, change) {
  const usual = isOwn ? "default" : `${value} (default)`;
  const choice = select([["", usual], ...options.map((one) => [one, one])], isOwn ? value : "");
  choice.setAttribute("aria-label", label);
  choice.addEventListener("change", () => change(choice.value || null));
  return choice;
}

/** One kind of work: what it is for, whose account does it and at which model it starts. */
function kindCells(one, roles, page) {
  const { kind } = one;
  const role = choiceOf(`${kind} goes to`, roles.roles, one.role, one.ownRole, (value) =>
    save(page, kind, { agents: { [kind]: value } }, () => `${kind} goes to ${value ?? "its default role"}.`),
  );
  const tier = choiceOf(`${kind} starts at`, roles.tiers, one.tier, one.ownTier, (value) =>
    save(page, kind, { kindTiers: { [kind]: value } }, () => `${kind} starts at ${value ?? "its default model"}.`),
  );
  const { error } = page.view;
  const refused = error?.name === kind ? el("span", { class: "refused", text: error.text }) : null;
  return [kind, el("span", { class: "muted" }, one.for, refused), role, tier];
}

function kindsBlock(roles, page) {
  return section(
    "Kinds of work",
    el("p", {
      class: "muted",
      text: "Every item on a team's list has a kind. A child that works on one goes to an account of this role, and starts at this model until enough checks are on record to choose a better one.",
    }),
    table(
      ["Kind", "", "Goes to", "Starts at"],
      (roles.kinds ?? []).map((one) => kindCells(one, roles, page)),
    ),
  );
}

function agentsBlock(roles, page) {
  return section(
    "Subagents by name",
    el("p", {
      class: "muted",
      text: "Which role each type of subagent goes to in balance mode, where it has a name of its own. Any other type goes to coding.",
    }),
    table(["Type", "Goes to", ""], agentRows(roles, page)),
    addAgentForm(roles, page),
  );
}

function chainBlock(roles, page) {
  const { view } = page;
  const chain = roles.chain ?? [];
  const send = (next) => save(page, "page", { chain: next }, () => "The master order is saved.");
  const rows = chain.map((name, at) => [
    `${at + 1}. ${name}`,
    el(
      "span",
      {},
      button("Up", () => send(moved(chain, at, -1))),
      button("Down", () => send(moved(chain, at, 1))),
      button("Remove", () => send(chain.filter((one) => one !== name))),
    ),
  ]);
  const free = roles.profiles.filter((profile) => profile.mainSession && !chain.includes(profile.name));
  const choice = select(
    [["", "-- add a master --"], ...free.map((profile) => [profile.name, profile.name])],
    view.chainAdd,
  );
  choice.addEventListener("change", () => {
    view.chainAdd = choice.value;
  });
  const add = button("Add", () => {
    if (!choice.value) return;
    const name = choice.value;
    view.chainAdd = "";
    send([...chain, name]);
  });
  return section(
    "Master order",
    el("p", { class: "muted", text: "When two masters are equally urgent, the one higher up goes first." }),
    chain.length === 0
      ? el("p", { class: "empty", text: "No order set: the most urgent master goes first." })
      : table(["Master", ""], rows),
    buttonRow(labelled("Add", choice), add),
  );
}

export function createRolesPage(actions) {
  const view = { mode: null, error: null, agent: "", agentRole: "coding", chainAdd: "" };
  const page = { actions, view };
  return {
    render(data) {
      const { roles } = data;
      if (!roles) return el("section", {}, head("Roles"), el("p", { class: "empty", text: "Reading the roles..." }));
      const state = pill("mode", roles.mode, "ok");
      return el(
        "section",
        {},
        head("Roles", el("div", { class: "pills" }, state)),
        view.error?.name === "page" ? notice(view.error.text, "error") : null,
        modeBlock(roles, page),
        gridBlock(roles, page),
        kindsBlock(roles, page),
        agentsBlock(roles, page),
        chainBlock(roles, page),
      );
    },
  };
}
