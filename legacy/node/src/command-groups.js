// The command groups that are about zclaude rather than about a session:
// `account` (the accounts zclaude knows), `setup` (what zclaude puts on the
// machine) and `self` (zclaude itself). Each is a word and a subcommand, so
// every journey is one group to look in. The handlers live with their own
// subjects; this file only says which word reaches which.

import { EXIT, usageError } from "./errors.js";
import { cmdProfile } from "./profile-commands.js";
import { installShimsCommand, removeShimsCommand } from "./account-commands.js";
import { installRenewal, removeRenewal, renewalStatus, renewNow } from "./renew-commands.js";
import { editorStatus, installEditor, removeEditor } from "./vscode-commands.js";
import { shimStatus } from "./global.js";
import { info, paint } from "./ui/log.js";
import { configureLogger, logFilePath } from "./logger.js";

/** `account <sub>`: what `profile-commands.js` calls its subcommands, plus `best`. */
const ACCOUNT_SUBCOMMANDS = Object.freeze([
  "add",
  "list",
  "show",
  "login",
  "logout",
  "rename",
  "remove",
  "check",
  "shell",
  "env",
  "best",
]);
const ACCOUNT_TO_PROFILE = Object.freeze({ check: "doctor" });

/**
 * @param {{options: object, env: NodeJS.ProcessEnv}} context
 * @param {{zaiLogin: Function, interactive: boolean, best: (context: object) => Promise<number>}} deps
 */
export function cmdAccountGroup(context, { zaiLogin, interactive, best }) {
  const [sub, ...rest] = context.options.args ?? [];
  if (!sub) throw usageError("`zclaude account` needs a subcommand.", `One of: ${ACCOUNT_SUBCOMMANDS.join(", ")}.`);
  if (!ACCOUNT_SUBCOMMANDS.includes(sub))
    throw usageError(`\`zclaude account ${sub}\` is not a command.`, `One of: ${ACCOUNT_SUBCOMMANDS.join(", ")}.`);
  if (sub === "best") return best({ ...context, options: { ...context.options, args: rest } });
  const options = { ...context.options, args: [ACCOUNT_TO_PROFILE[sub] ?? sub, ...rest] };
  return cmdProfile({ ...context, options }, { zaiLogin, interactive });
}

const SETUP_PARTS = Object.freeze(["shims", "editor", "renewal"]);

/** Everything zclaude can put on the machine, and whether each is there. */
async function setupStatus(context) {
  const grey = (text) => paint(text, "grey", process.stdout);
  const shims = shimStatus({ env: context.env });
  process.stdout.write(
    `shims    ${shims.installed ? "installed" : "not installed"}${shims.installed && !shims.onPath ? grey("  (not first on PATH in this shell)") : ""}  ${grey("zclaude setup shims")}\n`,
  );
  process.stdout.write(`editor   ${grey("zclaude setup editor")}\n`);
  await editorStatus({ ...context, options: { ...context.options, json: false } });
  process.stdout.write(`renewal  ${grey("zclaude setup renewal")}\n`);
  await renewalStatus({ ...context, options: { ...context.options, json: false } });
  info("The router service is `zclaude router on`; `zclaude router status` shows it.");
  return EXIT.OK;
}

/**
 * `setup [shims|editor|renewal] [--remove]`: what zclaude puts on the machine.
 * shims: `claude` on PATH and the editors' process wrapper, so every claude
 * follows `zclaude use`. editor: the zclaude item in VS Code-shaped editors.
 * renewal: the job that keeps rarely used logins from expiring.
 * @param {{options: object, env: NodeJS.ProcessEnv, platform?: NodeJS.Platform}} context
 */
export function cmdSetupGroup(context) {
  const [part, ...extra] = context.options.args ?? [];
  if (extra.length > 0) throw usageError("`zclaude setup` takes one part at a time.");
  const platform = context.platform ?? process.platform;
  const full = { ...context, platform };
  if (!part) return setupStatus(full);
  if (!SETUP_PARTS.includes(part))
    throw usageError(`\`zclaude setup ${part}\` is not a part.`, `One of: ${SETUP_PARTS.join(", ")}.`);
  const remove = Boolean(context.options.remove);
  if (part === "shims") return remove ? removeShimsCommand(full) : installShimsCommand(full);
  if (part === "editor") return remove ? removeEditor(full) : installEditor(full);
  return remove ? removeRenewal(full) : installRenewal(full);
}

const SELF_SUBCOMMANDS = Object.freeze(["info", "log", "update", "uninstall", "install"]);

/**
 * `self <info|log|update|uninstall|install>`, and two that are not listed:
 * `self renew`, which the renewal schedule runs, and `self services`, which
 * install.sh and `self update` run.
 * @param {{options: object, env: NodeJS.ProcessEnv}} context
 * @param {{info: Function, log: Function, update: Function, uninstall: Function, install: Function, services: Function}} handlers
 */
export function cmdSelfGroup(context, handlers) {
  const [sub, ...rest] = context.options.args ?? [];
  if (!sub) throw usageError("`zclaude self` needs a subcommand.", `One of: ${SELF_SUBCOMMANDS.join(", ")}.`);
  const next = { ...context, options: { ...context.options, args: rest } };
  if (sub === "renew") return renewNow(next);
  if (sub === "services") return handlers.services(next);
  if (!SELF_SUBCOMMANDS.includes(sub))
    throw usageError(`\`zclaude self ${sub}\` is not a command.`, `One of: ${SELF_SUBCOMMANDS.join(", ")}.`);
  return handlers[sub](next);
}

/**
 * `zclaude api <verb>`: the interface the editor extension calls, and nothing
 * else does. The human commands are named for people and can be renamed when
 * the help is rewritten; an extension already loaded in a running editor
 * cannot be, so it speaks these verbs, which never change meaning. Each is the
 * human command it stands for, with --json and, where the person already
 * answered in the editor, --yes.
 *
 * The editor polls the reading verbs every few seconds, so those write no run
 * log (cli.js main); a verb that changes something (`changes`) does, since
 * that log is how a change made from the editor is traced afterwards.
 */
export const API_VERBS = Object.freeze({
  accounts: { command: "account", args: ["list"] },
  best: { command: "account", args: ["best"] },
  sessions: { command: "sessions", args: [] },
  state: { command: "use", args: [] },
  router: { command: "router", args: ["status"] },
  use: { command: "use", args: [], takes: 1, changes: true },
  pin: { command: "pin", args: [], takes: 1, changes: true },
  unpin: { command: "pin", args: [], extra: { clear: true }, changes: true },
  shims: { command: "setup", args: ["shims"], changes: true },
  "router-on": { command: "router", args: ["on"], extra: { yes: true }, changes: true },
  "router-off": { command: "router", args: ["off"], changes: true },
  sync: { command: "sync", args: ["status"] },
  "sync-now": { command: "sync", args: ["now"], changes: true },
  "sync-off": { command: "sync", args: ["off"], changes: true },
  // The editor's `sync on`: steps out as JSON lines, the passphrase in on stdin (sync-commands.js editorChannel).
  "sync-on": { command: "sync", args: ["on"], extra: { editor: true }, changes: true },
  // The editor's `sync login <machine>`, speaking the same way.
  "sync-login": { command: "sync", args: ["login"], takes: 1, extra: { editor: true }, changes: true },
  "sync-approve": { command: "sync", args: ["approve"], takes: 1, extra: { yes: true }, changes: true },
  "sync-deny": { command: "sync", args: ["deny"], takes: 1, changes: true },
  remove: { command: "account", args: ["remove"], takes: 1, extra: { yes: true }, changes: true },
  off: { command: "off", args: [], changes: true },
  // The permission mode new sessions start in: read it, or set it (a mode, or `next` to cycle).
  mode: { command: "mode", args: [] },
  "mode-set": { command: "mode", args: [], takes: 1, changes: true },
  on: { command: "on", args: [], changes: true },
});

/**
 * @param {{options: object, env: NodeJS.ProcessEnv}} context
 * @param {Record<string, (context: object) => unknown>} handlers the top-level command handlers
 */
export function cmdApiGroup(context, handlers) {
  const [verb, ...given] = context.options.args ?? [];
  const spec = verb ? API_VERBS[verb] : undefined;
  if (!spec)
    throw usageError(`\`zclaude api ${verb ?? ""}\` is not a verb.`, `One of: ${Object.keys(API_VERBS).join(", ")}.`);
  const takes = spec.takes ?? 0;
  if (given.length !== takes)
    throw usageError(`\`zclaude api ${verb}\` takes ${takes} argument${takes === 1 ? "" : "s"}.`);
  if (spec.changes && !logFilePath()) configureLogger({ env: context.env, argv: ["api", verb, ...given] });
  const options = { ...context.options, ...spec.extra, json: true, args: [...spec.args, ...given] };
  return handlers[spec.command]({ ...context, command: spec.command, options });
}
