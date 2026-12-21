// Every call the extension makes to the daemon: what it reads to draw a view, and
// `change`, its one way to write.

"use strict";

const vscode = require("vscode");
const { ApiError } = require("./api.js");
const { withUsage } = require("./accounts.js");
const { state, log, sayOutage, tell } = require("./host.js");

function settings() {
  return vscode.workspace.getConfiguration("zclaude");
}

/**
 * The default login, then every profile, each with its usage reading when the
 * hover is to show usage. The daemon caches each account's reading; `force`
 * looks them up again first (the Refresh command).
 * @returns {Promise<{entries: object[]}>}
 */
async function readEntries({ force = false } = {}) {
  const wantUsage = settings().get("showUsage", true);
  const [listed, readings] = await Promise.all([
    state.daemon.get("profiles"),
    wantUsage ? state.daemon.get(force ? "usage?force=1" : "usage") : Promise.resolve(null),
  ]);
  if (!Array.isArray(listed)) throw new ApiError("refused", "the daemon's list of accounts was not a list");
  return { entries: withUsage(listed, readings) };
}

/**
 * A read the bar can do without (`router`, `sync`, `sessions`, `best`, `use`, `state`):
 * its value, or the fallback when this daemon cannot give it (an area it
 * lacks, a read it refused). No daemon answering is still an error, since then
 * nothing else will answer either.
 */
async function optional(path, fallback = null) {
  try {
    const value = await state.daemon.get(path);
    return value && typeof value === "object" && !Array.isArray(value) ? value : fallback;
  } catch (error) {
    if (error.kind !== "refused") throw error;
    log(`zclaude ${path}: ${error.message}`);
    return fallback;
  }
}

/** On or off, the mode, the alternates and the consent text. */
function readRouter() {
  return optional("router");
}

/**
 * `GET state`'s `ranking`: per class the accounts best first, each with the latest
 * moment its perishable room must start being spent (null: nothing running, a reserve).
 */
async function readRanking() {
  const view = await optional("state");
  return view?.ranking ?? null;
}

/** What is running, counted by account and by the profile each was started on. */
function readBusy() {
  return optional("sessions", {});
}

/** Which profile Auto would launch, and why. */
async function readPick() {
  const best = await optional("best");
  return { pick: best?.profile ? best : null };
}

/** `GET use`: the active account, the pins and the shims. */
function readAccounts() {
  return optional("use");
}

/** Whether no daemon answered: none runs, or the one that ran did not reply. */
function isDown(error) {
  return error.kind === "notRunning" || error.kind === "unreachable";
}

/** Ask the daemon to change something, and say so, in its own words, when it does not: `{ok, reply}`. */
async function ask(method, path, body, what) {
  try {
    const reply = await state.daemon.call(method, path, body ?? undefined);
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

/** `GET sync`: on or off, as whom, the last round, the machines; null from a daemon without sync. */
function readSync() {
  return optional("sync");
}

module.exports = {
  ask,
  change,
  isDown,
  optional,
  readAccounts,
  readBusy,
  readEntries,
  readPick,
  readRanking,
  readRoles,
  readRouter,
  readSync,
  settings,
};
