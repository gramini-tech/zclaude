// Roles in the editor: what each profile does and how routing uses it. The daemon owns
// them (`GET roles`, `PUT roles`, `PATCH profiles/{name}`); this module words them for the
// hover and the menu and holds the choices a quick pick offers. Pure: no VS Code.

"use strict";

/** The four roles, with what each is for. A master plays every role and is the only one that runs a main session. */
const ROLES = Object.freeze([
  { role: "master", detail: "runs main sessions, and plays every role" },
  { role: "researcher", detail: "research and planning subagents" },
  { role: "coding", detail: "coding subagents, and any type not listed" },
  { role: "documentation", detail: "documentation subagents" },
]);

/** What each mode does, as `zclaude account roles` words it. */
const MODES = Object.freeze({
  failover: "one master does all of a session's work; the next most urgent master takes over when it is spent",
  balance:
    "the main agent stays on masters; each subagent goes to the most urgent profile holding its role, a master last",
});

/** "master, coding", or "" for a profile with no role. */
function rolesText(entry) {
  return Array.isArray(entry?.roles) ? entry.roles.join(", ") : "";
}

/** The profiles roles can be set on: every registered one (not the default login). */
function assignable(entries) {
  return entries.filter((entry) => entry.builtin !== true && entry.name !== "claude");
}

/** The role rows of a quick pick for one profile, the ones it holds ticked; a server of your own cannot be a master. */
function roleChoices(entry) {
  const held = new Set(entry.roles);
  return ROLES.filter((one) => one.role !== "master" || entry.primary !== false).map((one) => ({
    label: one.role,
    description: one.detail,
    picked: held.has(one.role),
  }));
}

/** The mode rows of a quick pick, the current one marked. */
function modeChoices(current) {
  return Object.entries(MODES).map(([mode, detail]) => ({
    label: `${mode === current ? "$(check)" : "$(blank)"} ${mode}`,
    description: detail,
    mode,
  }));
}

/** One line for the hover: the mode and who to change it. Null while no profile has a role. */
function rolesLine(roles) {
  if (!roles?.inUse) return null;
  return `$(organization) **Roles** ${roles.mode}`;
}

module.exports = { MODES, ROLES, assignable, modeChoices, rolesLine, rolesText, roleChoices };
