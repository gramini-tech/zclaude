// `zclaude use` and `zclaude pin`: which account every claude on the machine
// starts on, and the folders that keep one of their own.

import { AUTO_ACCOUNT, DEFAULT_ACCOUNT, readAccounts, setActive, setPin } from "./active.js";
import { EXIT, usageError } from "./errors.js";
import { installShims, shimStatus, uninstallShims } from "./global.js";
import { log } from "./logger.js";
import { writeState } from "./store.js";
import { findProfile, listProfiles } from "./profiles.js";
import { info, success, warn } from "./ui/log.js";
import { printView } from "./ui/panel.js";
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

/** The account's name as the title says it. */
function titleOf(account) {
  if (account === DEFAULT_ACCOUNT) return "your default login";
  if (account === AUTO_ACCOUNT) return "auto (the account with the most room)";
  return account;
}

/**
 * `zclaude use` with no account: where new sessions start, then the router,
 * sync, the shims and the pins, each with the command that changes it.
 */
async function showOverview(state, env) {
  const [{ loadRouterConfig }, { readSyncState, isOn }, { isOff }] = await Promise.all([
    import("./router/config.js"),
    import("./sync/engine.js"),
    import("./kill-switch.js"),
  ]);
  if (isOff(env)) {
    printView({
      title: "zclaude is off: every claude starts on your default login",
      hint: "`zclaude on` puts zclaude back as it was.",
    });
    return EXIT.OK;
  }
  const [{ config }, sync] = await Promise.all([loadRouterConfig({ env }), readSyncState(env).catch(() => null)]);
  const since = state.since
    ? new Date(state.since).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })
    : null;
  const shims = state.shims.installed
    ? state.shims.onPath
      ? null
      : { label: "shims", value: "this terminal finds another claude first", action: "open a new terminal" }
    : { label: "shims", value: "not installed: only `zclaude` launches follow this", action: "zclaude setup shims" };
  printView({
    title: `New sessions start on ${titleOf(state.active)}`,
    rows: [
      since ? { label: "since", value: since } : null,
      config.enabled
        ? { label: "router", value: `on · ${config.anthropic}`, action: "zclaude router off" }
        : { label: "router", value: "off", action: "zclaude router on" },
      sync && isOn(sync)
        ? { label: "sync", value: `on${sync.email ? ` · ${sync.email}` : ""}`, action: "zclaude sync status" }
        : { label: "sync", value: "off", action: "zclaude sync on" },
      shims,
      ...Object.entries(state.pins).map(([dir, account]) => ({
        label: "pinned",
        value: `${dir} → ${titleOf(account)}`,
      })),
    ],
    hint: "Switch: `zclaude use <account>` · usage: `zclaude usage` · kill switch: `zclaude off`",
  });
  return EXIT.OK;
}

export async function installShimsCommand({ env, platform = process.platform, options }) {
  const done = await installShims({ env, platform });
  await writeState({ shimsDeclined: false }, env);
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
  // Shims are on by default and every install puts them back (self-commands.js ensureShims), so
  // removing them by hand is recorded as this machine's choice, which only `setup shims` undoes.
  await writeState({ shimsDeclined: true }, env);
  if (options.json) return printJson(done);
  success("Shims removed; plain `claude` is Claude Code's own again in new terminals.");
  info("  Updates leave them out from now on; `zclaude setup shims` puts them back.");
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
    return options.json ? printJson(state) : showOverview(state, env);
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
