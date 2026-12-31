// Every call the extension makes to the daemon: what it reads to draw a view, and
// `change`, its one way to write.

"use strict";

const vscode = require("vscode");
const { ApiError } = require("./api.js");
const { busyByName, selection, withUsage } = require("./accounts.js");
const { View } = require("./view.js");
const { folder, state, log, sayOutage, tell } = require("./host.js");

function settings() {
  return vscode.workspace.getConfiguration("cdeck");
}

/**
 * A read the bar can do without (`router`, `fleet`, `sessions`, `best`, `use`):
 * its value, or the fallback when this daemon cannot give it (an area it
 * lacks, a read it refused). No daemon answering is still an error, since then
 * nothing else will answer either. A daemon without the route (404) is said
 * nowhere when `quiet` is set: that is its version, not a fault.
 */
async function optional(path, fallback = null, { quiet = false } = {}) {
  try {
    const value = await state.daemon.get(path);
    return value && typeof value === "object" && !Array.isArray(value) ? value : fallback;
  } catch (error) {
    if (error.kind !== "refused") throw error;
    if (!(quiet && error.status === 404)) log(`cdeck ${path}: ${error.message}`);
    return fallback;
  }
}

/** On or off, the mode, the alternates and the consent text. */
function readRouter() {
  return optional("router");
}

/** Which profile Auto would launch, and why. */
async function readPick() {
  const best = await optional("best");
  return { pick: best?.profile ? best : null };
}

/** Whether no daemon answered: none runs, or the one that ran did not reply. */
function isDown(error) {
  return error.kind === "notRunning" || error.kind === "unreachable";
}

/**
 * Ask the daemon to change something, and say so, in its own words, when it does not: `{ok, reply}`.
 * What was read before a change it took is read again, so a refresh right after shows it.
 */
async function ask(method, path, body, what) {
  try {
    const reply = await state.daemon.call(method, path, body ?? undefined);
    view().forget();
    return { ok: true, reply };
  } catch (error) {
    if (isDown(error)) {
      sayOutage(error);
      return { ok: false, reply: null };
    }
    log(`could not ${what}: ${error.message}`);
    tell(`Could not ${what}: ${error.message}`, "error");
    return { ok: false, reply: null };
  }
}

/** [`ask`] for a caller that only needs to know whether it was taken. */
async function change(method, path, body, what) {
  return (await ask(method, path, body, what)).ok;
}

/** `GET roles`: the routing mode, each profile's roles, the subagent map; null from a daemon without roles. */
function readRoles() {
  return optional("roles");
}

/** `GET fleet`: its name, how many machines, who asks to join, and what is not as it should be; null from an older daemon. */
function readFleet() {
  return optional("fleet", null, { quiet: true });
}

/** The permission mode new sessions start in, what it means, and the next one; null when the daemon gives none. */
async function readMode() {
  const mode = await optional("mode");
  return mode?.mode ? mode : null;
}

/** `GET profiles`: the default login, then every profile. The one read nothing can be shown without. */
async function readProfiles() {
  const listed = await state.daemon.get("profiles");
  if (!Array.isArray(listed)) throw new ApiError("refused", "the daemon's list of accounts was not a list");
  return listed;
}

/** `GET usage`: each account's reading, as the daemon caches it; `force` looks them up again first. */
function readUsage({ force = false } = {}) {
  if (!settings().get("showUsage", true)) return Promise.resolve(null);
  return optional(force ? "usage?force=1" : "usage");
}

/** The read behind each part of the view (view.js). */
const READS = {
  profiles: readProfiles,
  usage: readUsage,
  use: () => optional("use"),
  // The counts by account.
  sessions: () => optional("sessions", {}, { quiet: true }),
  // Every machine with every team and what it is doing.
  machines: () => optional("machines", null, { quiet: true }),
  router: readRouter,
  fleet: readFleet,
  roles: readRoles,
  mode: readMode,
};

/** The view this window keeps, made on first use. */
function view() {
  state.view ??= new View(READS);
  return state.view;
}

/**
 * Everything the bar and the menu draw from, up to date: `entries` is every account with its
 * usage, `chosen` what a session in this window's folder starts on, `busy` the sessions per row,
 * `teams` every team of every machine with what it is doing (null from a daemon without the list).
 */
async function readView() {
  const { profiles, usage, use, sessions, machines, router, fleet, roles, mode } = await view().current();
  const entries = withUsage(profiles, usage);
  return {
    entries,
    chosen: use ? selection(use, folder()) : null,
    busy: busyByName(entries, sessions),
    teams: Array.isArray(machines?.machines) ? machines.machines.flatMap((one) => one.is?.teams ?? []) : null,
    router,
    fleet,
    roles,
    mode,
  };
}

module.exports = {
  ask,
  change,
  isDown,
  readMode,
  readPick,
  readRoles,
  readRouter,
  readView,
  settings,
  view,
};
