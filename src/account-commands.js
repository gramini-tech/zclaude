// `zclaude use` and `zclaude pin`: which account every claude on the machine
// starts on, and the folders that keep one of their own.

import { AUTO_ACCOUNT, DEFAULT_ACCOUNT, readAccounts, setActive, setPin } from "./active.js";
import { EXIT, usageError } from "./errors.js";
import { installShims, shimStatus, uninstallShims } from "./global.js";
import { log } from "./logger.js";
import { findProfile, listProfiles } from "./profiles.js";
import { info, success, warn } from "./ui/log.js";
import { notPrimary } from "./profiles/local.js";

function printJson(value) {
  process.stdout.write(`${JSON.stringify(value, null, 2)}\n`);
  return EXIT.OK;
}

/** The account a name means, or a usage error listing the ones that exist. */
async function requireAccount(name, env, what) {
  const profiles = await listProfiles(env);
  const found = findProfile(profiles, name);
  const accounts = profiles.filter((profile) => profile.primary !== false);
  if (!found)
    throw usageError(`There is no account called "${name}".`, `One of: ${accounts.map((p) => p.id).join(", ")}.`);
  if (found.primary === false) throw notPrimary(found.id, what, found.equivalent);
  return found;
}

function describe(account) {
  if (account === DEFAULT_ACCOUNT) return "your default login";
  if (account === AUTO_ACCOUNT) return "whichever Anthropic profile has the most room when a session starts";
  return `"${account}"`;
}

async function overview(env) {
  const accounts = await readAccounts(env);
  return { ...accounts, shims: shimStatus({ env }) };
}

function showOverview(state) {
  info(`Active: ${describe(state.active)}${state.since ? ` (since ${state.since})` : ""}.`);
  const pins = Object.entries(state.pins);
  for (const [dir, account] of pins) info(`  ${dir} is pinned to ${describe(account)}.`);
  if (!state.shims.installed) {
    warn("The claude shims are not installed, so only `zclaude` launches follow this.");
    info("  `zclaude setup shims` makes plain `claude` and the editor follow it too.");
  } else if (!state.shims.onPath) {
    warn(`This shell does not find ${state.shims.dir}/claude first. Open a new terminal.`);
  }
  return EXIT.OK;
}

export async function installShimsCommand({ env, platform = process.platform, options }) {
  const done = await installShims({ env, platform });
  if (options.json) return printJson({ ...done, ...(await overview(env)) });
  success(`Shims written to ${done.dir}.`);
  for (const path of done.rc) info(`  ${path} puts them first on PATH; open a new terminal to pick it up.`);
  if (done.rc.length === 0)
    warn(`No ~/.zshrc or ~/.bashrc was found. Put ${done.dir} first on PATH yourself for plain \`claude\`.`);
  reportEditors(done.editors);
  return EXIT.OK;
}

/** What happened to each editor's wrapper setting. */
const EDITOR_OUTCOMES = Object.freeze({
  set: [info, "new Claude Code sessions follow it now, no reload needed."],
  removed: [info, "Claude Code's process wrapper setting removed."],
  foreign: [warn, "claudeCode.claudeProcessWrapper is set to something else, so it was left alone."],
});

function reportEditors(editors) {
  for (const { label, outcome } of editors) {
    const said = EDITOR_OUTCOMES[outcome];
    if (said) said[0](`  ${label}: ${said[1]}`);
  }
}

export async function removeShimsCommand({ env, platform = process.platform, options }) {
  const done = await uninstallShims({ env, platform });
  if (options.json) return printJson(done);
  success("Shims removed; plain `claude` is Claude Code's own again in new terminals.");
  for (const path of done.rc) info(`  Took the PATH line out of ${path}.`);
  reportEditors(done.editors);
  return EXIT.OK;
}

/**
 * `zclaude use [account]`: show or set the account every new claude starts on.
 * @param {{options: object, env: NodeJS.ProcessEnv, platform?: NodeJS.Platform}} context
 */
export async function cmdUse({ options, env }) {
  const [name, ...extra] = options.args ?? [];
  if (extra.length > 0) throw usageError("`zclaude use` takes one account.");
  if (!name) {
    const state = await overview(env);
    return options.json ? printJson(state) : showOverview(state);
  }
  const account = await requireAccount(name, env, "be the account sessions start on");
  const next = await setActive(account.id, env);
  log.info("accounts", "active account set", { account: account.id });
  if (options.json) return printJson({ ...next, shims: shimStatus({ env }) });
  success(`New Claude Code sessions start on ${describe(account.id)}.`);
  info("  Running sessions keep the account they started on. To carry one over, leave it and run `claude -c`.");
  if (account.share && !account.share.history)
    warn(`"${account.id}" does not share history, so sessions from other accounts cannot be resumed there.`);
  if (!shimStatus({ env }).installed) info("  `zclaude setup shims` makes plain `claude` and editors follow this.");
  return EXIT.OK;
}

/**
 * `zclaude pin [account] [--dir d]`, `zclaude pin --clear`: a folder that keeps
 * its own account whatever `zclaude use` says.
 */
export async function cmdPin({ options, env, cwd }) {
  const [name, ...extra] = options.args ?? [];
  if (extra.length > 0) throw usageError("`zclaude pin` takes one account.");
  const dir = options.dir ?? cwd;
  if (options.clear) {
    if (name) throw usageError("`zclaude pin --clear` takes no account.");
    const done = await setPin(dir, null, env);
    if (options.json) return printJson(done);
    success(`${done.dir} follows the active account again.`);
    return EXIT.OK;
  }
  if (!name) {
    const { pins } = await readAccounts(env);
    if (options.json) return printJson(pins);
    const entries = Object.entries(pins);
    if (entries.length === 0) info("No folder is pinned.");
    for (const [path, account] of entries) info(`${path} → ${describe(account)}`);
    return EXIT.OK;
  }
  const account = await requireAccount(name, env, "be a folder's account");
  const done = await setPin(dir, account.id, env);
  log.info("accounts", "folder pinned", { dir: done.dir, account: account.id });
  if (options.json) return printJson(done);
  success(`Claude Code sessions in ${done.dir} start on ${describe(account.id)}.`);
  return EXIT.OK;
}
