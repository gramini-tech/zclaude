// Command-line front end: parsing, the launch path, and the small commands.
//
// Larger command groups live in their own modules (profile-commands.js,
// router-commands.js, renew-commands.js, vscode-commands.js, self-commands.js),
// and the Z.ai sign-in in zai-login.js.

import { dirname, join } from "node:path";

import {
  buildPlainEnv,
  buildProfileEnv,
  buildZaiEnv,
  claudeVersion,
  isExecutableFile,
  overridingAuthVars,
  requireClaude,
  runClaude,
} from "./claude.js";
import { claudeSettingsTiers, describeConflicts, SESSION_KEYS, settingsConflicts } from "./claude-settings.js";
import { flag, VERSION, zaiConfig, zclaudeHome } from "./config.js";
import { EXIT, InterruptedError, usageError } from "./errors.js";
import { configureLogger, formatEntry, listLogs, log, logFilePath, readLog } from "./logger.js";
import { DEFAULT_ACCOUNT, resolveAccount } from "./active.js";
import { isShim } from "./global.js";
import { notPrimary } from "./profiles/local.js";
import { ownCustomHeaders, routingInject } from "./router/inject.js";
import { findProfile, listProfiles, takeProfileArgument } from "./profiles.js";
import { defaultLoginDir } from "./profiles/launch.js";
import { CLAUDE_COMMANDS, OWN_COMMANDS } from "./profiles/paths.js";
import { getRegistered } from "./profiles/registry.js";
import {
  extraEnv,
  fileConfiguresModels,
  loadLayeredConfig,
  MANAGED_KEYS,
  permissionMode,
  withPermissionMode,
  projectEnvPath,
  resolveModels,
  resolveProfileDefault,
  userSettingsPath,
  writeSettingsFile,
} from "./settings.js";
import { readState, writeState } from "./store.js";
import { debug, info, mask, paint, setQuiet, setVerbose, success, warn } from "./ui/log.js";
import { defaultLoginRecord, usageKeyOf } from "./usage/index.js";
import { loadRouterConfig } from "./router/config.js";

// Every launch, editor sessions included, starts in this file, so it imports
// only what the launch itself needs. A command's own code, the menus, the
// wizard, the router's process and Z.ai's client load when they are used.
const profileCommands = () => import("./profile-commands.js");
/** @type {(...args: Parameters<typeof import("./zai-login.js").zaiSignIn>) => ReturnType<typeof import("./zai-login.js").zaiSignIn>} */
const zaiSignIn = async (...args) => (await import("./zai-login.js")).zaiSignIn(...args);

// ------------------------------------------------------------------ parsing

export const COMMAND_NAMES = OWN_COMMANDS;
const COMMANDS = new Set(COMMAND_NAMES);
// Commands that take their own subcommand and names, collected into options.args.
const COMMAND_GROUPS = new Set(["account", "router", "sync", "setup", "self", "use", "pin", "help", "api", "mode"]);
const VALUE_FLAGS = Object.freeze({
  "--callback-port": "callbackPort",
  "--account": "profile",
  "--provider": "provider",
  "--share": "share",
  "--email": "email",
  "--log-level": "logLevel",
  "--class": "class",
  "--log-file": "logFile",
  "--model": "model",
  "--subagent-model": "subagentModel",
  "--fast-model": "fastModel",
  "--dir": "dir",
  "--url": "url",
  "-n": "number",
});
const BOOL_FLAGS = Object.freeze({
  "--editor": "editor",
  "--no-banner": "noBanner",
  "--reconfigure": "reconfigure",
  "--no-login": "noLogin",
  "--no-browser": "noBrowser",
  "--paste": "paste",
  "--api-key": "apiKey",
  "--verbose": "verbose",
  "--json": "json",
  "--quiet": "quiet",
  "--no-log": "noLog",
  "--keep-config": "keepConfig",
  "--path": "pathOnly",
  "--yes": "yes",
  "--fix": "fix",
  "--force": "force",
  "--replace": "replace",
  "--usage": "usage",
  "--no-usage": "noUsage",
  "--sso": "sso",
  "--console": "console",
  "--print": "print",
  "--clear": "clear",
  "--wrapper": "wrapper",
  "--balanced": "balanced",
  "--remove": "remove",
  "--init": "init",
  "--summary": "summary",
  "--forget": "forget",
  "--erase": "erase",
});

/** Parse `--flag value` or `--flag=value`; returns { key, value, consumed }. */
function takeValueFlag(argv, index) {
  const arg = argv[index];
  const eq = arg.indexOf("=");
  const name = eq === -1 ? arg : arg.slice(0, eq);
  if (!Object.hasOwn(VALUE_FLAGS, name)) return null;
  const inline = eq !== -1;
  const value = inline ? arg.slice(eq + 1) : argv[index + 1];
  const missing = value === undefined || value === "" || (!inline && value.startsWith("-"));
  if (missing) throw usageError(`${name} needs a value.`, `Example: zclaude ${name} glm-5.3`);
  return { key: VALUE_FLAGS[name], value, consumed: inline ? 1 : 2 };
}

/**
 * Whether this argument could be one of ours to read a value for.
 *
 * Short flags (`-n`) are only zclaude's once a command has been named. Before
 * that, a leading `-` belongs to claude, and swallowing one here would change
 * what the child receives.
 */
function ourFlag(arg, command) {
  return arg.startsWith("--") || (command !== null && arg.startsWith("-"));
}

export function parseArgs(argv) {
  const options = {};
  let command = null;
  let passthrough = [];
  let i = 0;
  while (i < argv.length) {
    const arg = argv[i];
    if (arg === "--") {
      passthrough = argv.slice(i + 1);
      break;
    }
    const valueFlag = ourFlag(arg, command) ? takeValueFlag(argv, i) : null;
    if (valueFlag) {
      options[valueFlag.key] = valueFlag.value;
      i += valueFlag.consumed;
      continue;
    }
    if (Object.hasOwn(BOOL_FLAGS, arg)) {
      options[BOOL_FLAGS[arg]] = true;
      i += 1;
      continue;
    }
    // `--help` after a command is that command's page; `help <topic>` names one.
    if (arg === "-h" || arg === "--help")
      return { command: "help", options: { ...options, args: [command].filter(Boolean) }, passthrough };
    if (arg === "-V" || arg === "--version") return { command: "version", options, passthrough };
    if (!command && !arg.startsWith("-") && COMMANDS.has(arg)) {
      command = arg;
      i += 1;
      continue;
    }
    if (command && COMMAND_GROUPS.has(command) && !arg.startsWith("-")) {
      options.args = [...(options.args ?? []), arg];
      i += 1;
      continue;
    }
    if (command)
      throw usageError(
        `Unknown argument for \`zclaude ${command}\`: ${arg}`,
        "Run `zclaude --help` for the list of options.",
      );
    passthrough = argv.slice(i);
    break;
  }
  return { command: command ?? "launch", options, passthrough };
}

/** `zclaude help [topic]`, and `--help` after a command: that journey's page, or the overview. */
async function cmdHelp({ options }) {
  const { helpText } = await import("./help.js");
  process.stdout.write(helpText(options.args?.[0]));
  return EXIT.OK;
}

// ------------------------------------------------------------------ helpers

function isInteractive() {
  return Boolean(process.stdin.isTTY && process.stdout.isTTY);
}

function reportWarnings(layered) {
  for (const record of [layered.project, layered.user]) {
    for (const message of record.warnings) warn(message);
  }
}

/**
 * Ask what to do when a settings file would override this session. Claude Code
 * applies its settings `env` block over the process environment, so a value
 * there silently wins; that is a decision for the user, never a warning zclaude
 * shrugs off, and zclaude never edits those files itself.
 */
async function resolveSettingsConflict({ env, childEnv, cwd, interactive, lenient = false, outranked = null }) {
  const found = await settingsConflicts({ childEnv, cwd, outranked });
  if (found.length === 0) return;
  log.warn("config", "settings env block overrides the session", found);
  const files = found.map((entry) => `${entry.path} (${entry.tier})`).join(", ");
  const explanation = `${files} ${found.length === 1 ? "has an env block" : "have env blocks"} that Claude Code applies over the environment zclaude sets:\n${describeConflicts(found).join("\n")}`;
  if (flag(env, "ZCLAUDE_ALLOW_SETTINGS_OVERRIDE")) {
    warn(`${explanation}\nContinuing because ZCLAUDE_ALLOW_SETTINGS_OVERRIDE is set.`);
    return;
  }
  if (lenient) {
    // A session started through a shim has nobody at a prompt, and refusing
    // would leave an editor with a panel that never starts. Said, then run.
    warn(`${explanation}\nStarting anyway: this claude was started through the zclaude shim.`);
    return;
  }
  const managed = found.filter((entry) => entry.tier === "managed");
  if (managed.length > 0)
    warn(
      "Managed settings come from a machine-wide policy. No profile can opt out of them; ask whoever set the policy.",
    );
  if (!interactive) {
    throw usageError(
      `${explanation}\nThe session would not run the way zclaude configured it.`,
      "Edit that env block, or set ZCLAUDE_ALLOW_SETTINGS_OVERRIDE=1 to launch anyway. zclaude never edits Claude Code's files.",
    );
  }
  process.stderr.write(`${explanation}\n`);
  const { confirmChoice } = await import("./ui/wizard.js");
  const choice = await confirmChoice(
    "Claude Code will apply those settings values. What do you want to do?",
    [
      { name: "Quit so I can edit the settings file", value: "quit" },
      { name: "Launch anyway with the settings values in effect", value: "continue" },
    ],
    "quit",
  );
  log.info("config", "settings conflict decision", { choice });
  if (choice !== "quit") return;
  const keys = found.flatMap((entry) => entry.conflicts.map((conflict) => conflict.key));
  info(`Remove or adjust ${[...new Set(keys)].join(", ")} in ${files}, then run zclaude again.`);
  throw new InterruptedError("Stopped to let you edit the settings file.");
}

function flagModels(options) {
  return { primary: options.model, subagent: options.subagentModel, fast: options.fastModel };
}
// ------------------------------------------------------------------- wizard

function wizardNeeded(layered, options = {}) {
  const projectConfigured = layered.project.exists && fileConfiguresModels(layered.project);
  return Boolean(options.reconfigure) || (!layered.user.exists && !projectConfigured);
}

async function maybeRunWizard({ options, env, layered, interactive, models, availableModels, cwd }) {
  if (!wizardNeeded(layered, options)) return models;
  if (!interactive) {
    debug("Model wizard skipped: not an interactive terminal");
    return models;
  }
  if (availableModels.length === 0) warn("Could not fetch the model list from Z.ai; showing known models instead.");
  const { chooseSaveLocation, knownModels, runModelWizard } = await import("./ui/wizard.js");
  const chosen = await runModelWizard({
    models: availableModels.length > 0 ? availableModels : knownModels(),
    current: models,
  });
  const flags = flagModels(options);
  const final = { sources: {} };
  for (const slot of ["primary", "subagent", "fast"]) {
    const fromFlag = flags[slot];
    final[slot] = fromFlag ?? chosen[slot];
    final.sources[slot] = fromFlag ? "flag" : "wizard";
  }
  log.info("config", "wizard choices", chosen);
  const where = await chooseSaveLocation({
    projectPath: projectEnvPath(cwd),
    userPath: userSettingsPath(env),
    userExists: layered.user.exists,
  });
  const updates = {
    [MANAGED_KEYS.primary]: chosen.primary,
    [MANAGED_KEYS.subagent]: chosen.subagent,
    [MANAGED_KEYS.fast]: chosen.fast,
  };
  if (where === "project") success(`Saved to ${await writeSettingsFile(projectEnvPath(cwd), updates)}`);
  else if (where === "user") success(`Saved to ${await writeSettingsFile(userSettingsPath(env), updates)}`);
  else info("Using these models for this session only.");
  return final;
}

function warnUnknownModels(models, availableModels) {
  if (availableModels.length === 0) return;
  const ids = new Set(availableModels.map((model) => model.id.toLowerCase()));
  for (const slot of ["primary", "subagent", "fast"]) {
    const id = String(models[slot])
      .replace(/\[1m\]$/iu, "")
      .toLowerCase();
    if (!ids.has(id))
      warn(
        `Model "${models[slot]}" (${slot}) is not in the list Z.ai returned for your plan. Run \`zclaude --reconfigure\` to pick another.`,
      );
  }
}

// ------------------------------------------------------------------- launch

/**
 * What the usage layer needs to look a profile up. `claude` is the default
 * login, whose Keychain item carries no directory hash; Auto has no account of
 * its own.
 */
export function usageRecords(profiles, env = process.env) {
  return profiles
    .map((profile) => {
      if (profile.id === "claude") return defaultLoginRecord(env);
      if (profile.configDir)
        return { name: profile.id, provider: profile.provider ?? "anthropic", dir: profile.configDir };
      return null;
    })
    .filter(Boolean);
}

/** Usage costs network calls, so it stays out of scripts and out of the way. */
function usageWanted({ options, env, interactive }) {
  return interactive && !options.noUsage && !flag(env, "ZCLAUDE_NO_USAGE");
}

const PROFILE_SOURCES = Object.freeze({
  env: "ZCLAUDE_PROFILE in this shell",
  project: "the project's .zclaude/env",
  user: "your ~/.zclaude/settings",
});

/**
 * The picker, and the two things it can do besides pick: `s` signs a row whose
 * login has expired back in, and `a` adds a profile. Either way the launch
 * carries on into the profile concerned, because that is why it was chosen. A
 * sign-in that fails has said so and how to retry, and the launch goes ahead:
 * Claude Code asks for a login itself, which is no worse than before.
 */
async function askWhichProfile({ profiles, store, usageEnabled, busy, state, env, interactive }) {
  const picked = store
    ? await (
        await import("./ui/profile-menu.js")
      ).chooseProfileWithUsage(profiles, {
        defaultId: state.lastProfile,
        store,
        usageEnabled,
        busy,
        mode: await permissionMode(env),
        cycleMode: async () => {
          const { nextPermissionMode, setPermissionMode } = await import("./settings.js");
          return setPermissionMode(nextPermissionMode(await permissionMode(env)), env);
        },
      })
    : {
        id: await (await import("./ui/menu.js")).chooseProfile(profiles, { defaultId: state.lastProfile }),
        action: "launch",
      };
  const { addProfileInteractively, signInProfile } = await profileCommands();
  if (picked.action === "add") {
    const added = await addProfileInteractively({ env, zaiLogin: zaiSignIn });
    return { id: added, action: "launch", added: true };
  }
  if (picked.action === "signIn") {
    await signInProfile(picked.id, { env, zaiLogin: zaiSignIn, interactive }).catch((error) =>
      warn(`Signing in to "${picked.id}" failed: ${error.message}`),
    );
  }
  return picked;
}

/**
 * Which profile Auto would launch for a class of work. It never refuses: with
 * nothing readable it answers null and the caller falls back to the default
 * login.
 * @param {{env?: NodeJS.ProcessEnv, klass?: string, security?: object, fetchImpl?: typeof fetch, now?: number, force?: boolean}} [options]
 */
async function pickProfile({
  env = process.env,
  klass = "opus",
  security,
  fetchImpl,
  now = Date.now(),
  force = false,
} = {}) {
  const [{ inventory }, { pick }] = await Promise.all([
    import("./accounts/inventory.js"),
    import("./accounts/rank.js"),
  ]);
  const { accounts } = await inventory({ env, security, fetchImpl, now, force });
  return { ...pick(accounts, klass, { now }), accounts, klass };
}

/** Turn the Auto row into a real profile, or the default login when none can be read. */
async function resolveAuto({ profiles, env, interactive }) {
  const picked = await pickProfile({ env }).catch((error) => ({ target: null, reason: error.message }));
  const real = picked.target ? findProfile(profiles, picked.target) : null;
  if (!real) {
    warn(`Auto could not choose a profile (${picked.reason}), so this runs on your default login.`);
    return findProfile(profiles, "claude");
  }
  if (interactive) info(`Auto chose ${real.id}: ${picked.reason}.`);
  log.info("profile", "auto resolved", { to: real.id, reason: picked.reason });
  return real;
}

async function selectProfile({ options, env, layered, interactive, profiles }) {
  const known = (id) => Boolean(findProfile(profiles, id));
  const configured = resolveProfileDefault({ env, layered });
  let via = options.profile ? "flag" : (configured?.source ?? "menu");
  let profileId = options.profile ?? configured?.value ?? null;

  // A profile named by a config file may simply not exist on this machine:
  // .zclaude/env is committed, and a teammate has their own profiles. That is
  // a reason to ask rather than to fail; a wrong --account is still an error.
  if (profileId && via !== "flag" && !known(profileId)) {
    warn(
      `${PROFILE_SOURCES[via] ?? "Your configuration"} names the profile "${profileId}", which does not exist here.`,
    );
    log.warn("profile", "configured profile is unknown", { id: profileId, via });
    profileId = null;
    via = "menu";
  }
  let current = profiles;
  if (!profileId) {
    if (!interactive)
      throw usageError(
        "No profile selected and no terminal to ask.",
        "Name one (`zclaude work`), pass --account, or set ZCLAUDE_PROFILE.",
      );
    const state = await readState(env);
    const usageEnabled = usageWanted({ options, env, interactive });
    // The fetch starts before the prompt and is never awaited: the list has to
    // be on screen and usable while the numbers are still arriving.
    const store = usageEnabled
      ? (await import("./usage/store.js")).createUsageStore(usageRecords(profiles, env), { env })
      : null;
    store?.load().catch((error) => debug(`usage not loaded: ${error.message}`));
    const busy = flag(env, "ZCLAUDE_NO_SESSIONS")
      ? new Map()
      : await busyByName(profiles, env).catch((error) => {
          debug(`sessions not read: ${error.message}`);
          return new Map();
        });
    // A local model server is not something to launch, so the menu offers
    // only what a session can run on.
    const launchable = profiles.filter((profile) => profile.primary !== false);
    const picked = await askWhichProfile({ profiles: launchable, store, usageEnabled, busy, state, env, interactive });
    profileId = picked.id;
    if (picked.added) current = await listProfiles(env);
    await writeState({ lastProfile: profileId }, env).catch((error) => debug(`state not saved: ${error.message}`));
  }
  const profile = findProfile(current, profileId);
  log.info("profile", "profile selected", { id: profileId, known: Boolean(profile), via });
  if (!profile)
    throw usageError(`Unknown profile "${profileId}".`, `Available: ${current.map((item) => item.id).join(", ")}`);
  if (profile.primary === false) throw notPrimary(profile.id, "run a session", profile.equivalent);
  if (profile.meta) return resolveAuto({ profiles: current, env, interactive });
  debug(`Profile: ${profile.id}`);
  return profile;
}

async function cmdLaunch({ options, passthrough, env, cwd }) {
  const bin = requireClaude({ env });
  const interactive = isInteractive();
  const layered = await loadLayeredConfig({ cwd, env });
  reportWarnings(layered);
  if (interactive && !options.noBanner && !flag(env, "ZCLAUDE_NO_BANNER"))
    (await import("./ui/banner.js")).printBanner({ env });

  if (interactive) {
    const newer = await (await import("./update.js")).checkForUpdate({ env });
    if (newer) info(`zclaude ${newer} is available (you have ${VERSION}). Update with: zclaude self update`);
  }
  // `zclaude work` is `zclaude --account work`; anything that is not a profile
  // name is left alone and reaches claude as before.
  const profiles = await listProfiles(env);
  const shortcut = options.profile ? { profile: null, args: passthrough } : takeProfileArgument(passthrough, profiles);
  if (shortcut.profile) log.info("profile", "profile named as the first argument", { id: shortcut.profile });
  const profile = await selectProfile({
    options: shortcut.profile ? { ...options, profile: shortcut.profile } : options,
    env,
    layered,
    interactive,
    profiles,
  });
  return launchProfile({ bin, profile, claudeInput: shortcut.args, options, env, cwd, layered, interactive });
}

/**
 * Start claude on a chosen profile. The one launch path: `zclaude <profile>`,
 * the menu and the shims all end here.
 *
 * `lenient` is the shims' mode. Nobody is at a prompt there (an editor's
 * process wrapper, or a plain `claude` typed in a terminal), so a settings
 * conflict is reported and the session still starts. `forwardSignals` passes
 * SIGTERM and friends on to claude, for a parent that signals this process
 * alone; a terminal signals the whole group, and forwarding there would hand
 * claude every Ctrl-C twice. `routing` left out is decided here (maybeRoute);
 * null is a caller's decision that this session goes unrouted.
 * @param {{bin: string, profile: any, claudeInput: string[], options: any, env: NodeJS.ProcessEnv, cwd: string,
 *   layered: any, interactive: boolean, lenient?: boolean, forwardSignals?: boolean, onSpawn?: () => void,
 *   relay?: any, routing?: any}} launch
 */
async function launchProfile({
  bin,
  profile,
  claudeInput,
  options,
  env,
  cwd,
  layered,
  interactive,
  lenient = false,
  forwardSignals = false,
  onSpawn = () => {},
  relay = null,
  routing: givenRouting,
}) {
  // A registered profile brings its own config directory; the default login
  // brings none, and must not, because setting CLAUDE_CONFIG_DIR at all moves
  // Claude Code off the default login.
  const record = profile.configDir ? await getRegistered(profile.id, env) : null;
  const extra = extraEnv(layered);
  // A Z.ai profile points at one endpoint with one key, so there is nothing for
  // the router to choose between.
  // undefined: decide here; null: the caller decided on no router.
  const routing =
    givenRouting !== undefined
      ? givenRouting
      : profile.zai
        ? null
        : await maybeRoute({ env, interactive, profile: profile.id });
  const prepared = record
    ? await (await profileCommands()).launchContext(record, env, { inject: routing?.inject ?? null })
    : null;
  const accountKey = await usageKeyOf(
    record ? { name: record.name, provider: record.provider, dir: record.dir } : defaultLoginRecord(env),
  );
  const session = describeSession({ profile, prepared, env, cwd, routed: Boolean(routing), accountKey });
  const context = {
    bin,
    profile,
    prepared,
    routing,
    session,
    claudeInput,
    options,
    extra,
    env,
    cwd,
    lenient,
    forwardSignals,
    onSpawn,
    relay,
  };

  if (!profile.zai) return launchAnthropic({ ...context, interactive });
  const { resolveZaiKey } = await import("./zai-login.js");
  const credential = await resolveZaiKey({ options, env, interactive, profile: profile.id });
  return launchZai({ ...context, layered, interactive, credential });
}

/**
 * `zclaude exec [--wrapper] -- <claude args>`: what the shims run. Not for
 * people; `zclaude <profile>` is.
 *
 * The account comes from resolveAccount: a config directory the environment
 * already names (a pinned shell, or a claude started by another claude) is
 * left exactly as it is; otherwise a folder pin, then the active account.
 * Nothing reaches stdout but claude's own output, because an editor speaks to
 * claude over it, and nothing prompts.
 */
async function cmdExec({ options, passthrough, env, cwd }) {
  setQuiet(true);
  let args = passthrough;
  let bin = null;
  // The editor passes its bundled claude first. Taken only when it is an
  // executable that is not one of the shims, or a loop would follow.
  if (options.wrapper && args[0] && isExecutableFile(args[0]) && !isShim(args[0], env)) {
    bin = args[0];
    args = args.slice(1);
  }
  bin ??= requireClaude({ env });
  const depth = Number(env.ZCLAUDE_EXEC_DEPTH ?? 0) + 1;
  if (depth > 8) throw usageError("zclaude exec is calling itself; is a shim set as ZCLAUDE_CLAUDE_BIN?");
  const childBase = { ...env, ZCLAUDE_EXEC_DEPTH: String(depth) };
  const forwardSignals = !process.stdin.isTTY;
  // The kill switch (kill-switch.js): claude as the environment has it, which
  // is the default login unless the shell chose otherwise itself.
  const { isOff } = await import("./kill-switch.js");
  if (isOff(env)) {
    log.info("exec", "zclaude is off; claude started untouched");
    return runClaude(bin, args, childBase, { forwardSignals });
  }
  let spawned = false;
  const onSpawn = () => {
    spawned = true;
    // The shim's table, rebuilt now that claude is running, so it never delays
    // this launch; the next plain `claude` then starts without Node.
    import("./launch-build.js")
      .then(({ refreshLaunchTable }) => refreshLaunchTable({ env }))
      .catch((error) => log.warn("launch", "launch table not written", { error }));
  };
  try {
    const { source, account } = await resolveAccount({ env, cwd });
    log.info("exec", "account resolved", { source, account, wrapper: Boolean(options.wrapper) });
    if (source === "inherited") return await runClaude(bin, args, childBase, { forwardSignals, onSpawn });

    const profiles = await listProfiles(env);
    let profile = findProfile(profiles, account ?? DEFAULT_ACCOUNT);
    if (profile?.primary === false) profile = null;
    if (!profile) {
      warn(`zclaude: the ${source} account "${account}" no longer exists; starting your default login.`);
      profile = findProfile(profiles, DEFAULT_ACCOUNT);
    }
    if (profile.meta) profile = await resolveAuto({ profiles, env, interactive: false });
    const layered = await loadLayeredConfig({ cwd, env });
    // An editor session speaks stream-json and can be moved to a new account
    // at a turn boundary (handover.js); a terminal session belongs to its tty.
    const editor = Boolean(options.wrapper) && args.includes("stream-json");
    // What this session was started with: its account, whether routing was
    // on, and whether it reached the router. A change to the first two moves
    // it at its next turn boundary, and so does its router going away: a
    // session pointed at a router that is gone can only fail until it is
    // restarted, and the restart starts it unrouted on the same account.
    const routedAtStart = await routingOn(env);
    const modeAtStart = await permissionMode(env);
    const routing = profile.zai ? null : await maybeRoute({ env, interactive: false, profile: profile.id });
    const { readRouterState } = await import("./router/state.js");
    const wanted = async () => {
      const now = await resolveAccount({ env, cwd });
      if (now.source === "inherited") return false;
      if (isOff(env)) return true;
      if (routing && !(await readRouterState(env))) {
        log.warn("exec", "the router this session used is gone; moving it at the next turn boundary");
        return true;
      }
      if ((await permissionMode(env)) !== modeAtStart) return true;
      return now.account !== account || (await routingOn(env)) !== routedAtStart;
    };
    return await launchProfile({
      bin,
      profile,
      claudeInput: args,
      options: {},
      env: childBase,
      cwd,
      layered,
      interactive: false,
      lenient: true,
      forwardSignals,
      onSpawn,
      relay: editor ? await editorRelay(wanted) : null,
      routing,
    });
  } catch (error) {
    // Every editor session and every plain `claude` starts here, so a zclaude
    // defect must never be the reason claude does not start. Before claude is
    // running, the error is said and claude starts as the environment has it;
    // after, it is claude's own and passes through untouched.
    if (spawned) throw error;
    warn(`zclaude: ${error.message}. Starting claude without zclaude's account choice.`);
    log.error("exec", "account choice failed; claude started as the environment has it", { error });
    return runClaude(bin, args, childBase, { forwardSignals });
  }
}

/** The hand-over relay for an editor session, which a terminal session never loads. */
async function editorRelay(wanted) {
  const { relay } = await import("./handover.js");
  return (child) => relay(child, { wanted });
}

/** The Anthropic path: build the child environment, check it, and hand over. */
async function launchAnthropic(one) {
  const { bin, profile, prepared, routing, session, options, env, cwd, interactive, lenient, forwardSignals, onSpawn } =
    one;
  const { relay } = one;
  const chosen = [
    ...(prepared?.claudeArgs ?? []),
    ...(options.model ? ["--model", options.model] : []),
    ...one.claudeInput,
  ];
  const args = withPermissionMode(chosen, one.claudeInput, CLAUDE_COMMANDS, await permissionMode(env));
  const extra = { ...one.extra, ...routing?.inject };
  const childEnv = prepared
    ? buildProfileEnv({ baseEnv: env, configDir: prepared.configDir, extra })
    : buildPlainEnv({ baseEnv: env, extra });
  if (prepared)
    await resolveSettingsConflict({
      env,
      childEnv,
      cwd,
      interactive,
      lenient,
      outranked: routing?.outranked ?? null,
    });
  reportInheritedAuth(childEnv, profile, routing);
  await warnIfBusy(session, env, interactive);
  try {
    return await runClaude(bin, args, childEnv, { session, trackerEnv: env, forwardSignals, onSpawn, relay });
  } finally {
    // A router this launch started belongs to this launch. One it adopted keeps
    // serving whoever else is using it.
    await routing?.close();
  }
}

/**
 * Start or adopt a router for this launch, when routing is on.
 *
 * The session keeps its own login: Claude Code sends it in `authorization`,
 * and the router passes it to Anthropic untouched. What the session adds is
 * the router's address and two headers of zclaude's own, through
 * ANTHROPIC_CUSTOM_HEADERS: the token that admits it, and the profile it
 * started on, so the quota readings on its responses are filed under the
 * right account. Headers the person set already are kept, ours after them.
 *
 * ENABLE_TOOL_SEARCH goes with them because a non-first-party base URL turns
 * MCP tool search off, and losing it silently on a large server set is the kind
 * of regression that gets blamed on the model.
 *
 * Failing to start one is never fatal. The launch continues unrouted, which is
 * exactly how it behaved before any of this existed.
 */
async function maybeRoute({ env, interactive, profile }) {
  const { config, warnings } = await loadRouterConfig({ env });
  if (!config.enabled) return null;
  if (interactive) for (const warning of warnings) warn(warning);

  const { ensureRouter } = await import("./router/state.js");
  const started = await ensureRouter({ env }).catch((error) => {
    log.warn("router", "launch continued unrouted", { error });
    return null;
  });
  if (!started) {
    warn("The router is not answering, so this session goes straight to Anthropic. `zclaude router status` says why.");
    return null;
  }
  const inject = routingInject({ url: started.url, token: started.token, profile, own: await ownCustomHeaders(env) });
  log.info("router", "session routed", { url: started.url, adopted: started.adopted, anthropic: config.anthropic });
  if (interactive) {
    info(`Routing through ${started.url}${started.adopted ? "" : " (started for this session)"}.`);
  }
  return {
    inject,
    // These are written into the --settings tier, which outranks every tier
    // the conflict check reads, so a user settings file naming an endpoint is
    // not a conflict here even though it looks like one.
    outranked: new Set(["ANTHROPIC_BASE_URL", "ANTHROPIC_CUSTOM_HEADERS"]),
    close: started.close,
  };
}

/** Whether new sessions are routed now. */
async function routingOn(env) {
  return (await loadRouterConfig({ env })).config.enabled === true;
}

/**
 * An API key inherited from the shell replaces an account login. It is
 * reported rather than stripped: someone may have set it deliberately.
 */
function reportInheritedAuth(childEnv, profile, routing = null) {
  const ours = new Set(Object.keys(routing?.inject ?? {}));
  const inherited = overridingAuthVars(childEnv).filter((key) => !ours.has(key));
  if (inherited.length === 0) return;
  warn(
    `${inherited.join(", ")} is set in this shell, so claude will use it instead of the ${profile.id} account login.`,
  );
  log.warn("profile", "inherited auth variables", { profile: profile.id, keys: inherited });
}

/** Pick models (wizard when needed), report quota, and hand off to claude. */
async function launchZai({
  bin,
  session,
  options,
  claudeInput,
  env,
  cwd,
  layered,
  interactive,
  credential,
  extra,
  prepared,
  lenient,
  forwardSignals,
  onSpawn,
  relay,
}) {
  const config = zaiConfig(env);
  const availableModels = credential.check?.models ?? [];
  log.info("auth", "credential resolved", {
    source: credential.source,
    key: mask(credential.apiKey),
    check: credential.check ? { status: credential.check.status, httpStatus: credential.check.httpStatus } : null,
    models: availableModels.map((model) => model.id),
  });
  const resolved = resolveModels({ flags: flagModels(options), env, layered });
  const models = await maybeRunWizard({ options, env, layered, interactive, models: resolved, availableModels, cwd });
  warnUnknownModels(models, availableModels);
  log.info("config", "models resolved", {
    primary: models.primary,
    subagent: models.subagent,
    fast: models.fast,
    sources: models.sources,
  });

  if (credential.check && credential.check.status !== "rejected") {
    const { fetchQuota, formatQuota, quotaExhausted } = await import("./zai.js");
    const quota = await fetchQuota(credential.apiKey, config);
    const line = formatQuota(quota);
    if (line) (quotaExhausted(quota) ? warn : info)(line);
  }
  const childEnv = buildZaiEnv({
    baseEnv: env,
    apiKey: credential.apiKey,
    config,
    models,
    extra,
    configDir: prepared.configDir,
  });
  await resolveSettingsConflict({ env, childEnv, cwd, interactive, lenient });
  info(`Launching claude on ${models.primary} (subagents: ${models.subagent}, fast: ${models.fast})`);
  await warnIfBusy(session, env, interactive);
  const zaiArgs = [...prepared.claudeArgs, ...claudeInput];
  const launchArgs = withPermissionMode(zaiArgs, claudeInput, CLAUDE_COMMANDS, await permissionMode(env));
  return runClaude(bin, launchArgs, childEnv, {
    session,
    trackerEnv: env,
    forwardSignals,
    onSpawn,
    relay,
  });
}

/** What the session list will show for this run. */
function describeSession({ profile, prepared, env, cwd, routed = false, accountKey = null }) {
  return {
    profile: profile.id,
    account: profile.description ?? null,
    // The account this session runs on, by identity, read as it starts: what
    // `byAccount` counts, so a default login re-signed later does not move it.
    accountKey,
    configDir: prepared?.configDir ?? defaultLoginDir(env),
    cwd,
    // A routed session authenticates with a local token and never touches its
    // profile's OAuth lineage, so it is not a refresher and must not make one
    // look busy. `busyProfiles` reads this.
    routed,
  };
}

/**
 * Say so when this account is already busy. Informative, never a gate: two
 * sessions on one account is a legitimate thing to do, and the reason to
 * mention it is that the second one shares the first one's five-hour window.
 */
/**
 * Running sessions per menu row, counted by the account each row holds now
 * rather than by the name a session was started under.
 */
async function busyByName(profiles, env) {
  const { allSessions, byAccount } = await import("./sessions/index.js");
  const counts = byAccount(await allSessions({ env }));
  const out = new Map();
  for (const record of usageRecords(profiles, env)) {
    const found = counts.get(await usageKeyOf(record));
    if (found) out.set(record.name, found);
  }
  return out;
}

async function warnIfBusy(session, env, interactive) {
  if (!interactive || flag(env, "ZCLAUDE_NO_SESSIONS")) return;
  try {
    const { liveSessions } = await import("./sessions/index.js");
    const sessions = await liveSessions({ env });
    const mine = sessions.filter((entry) => entry.accountKey === session.accountKey);
    if (mine.length === 0) return;
    const working = mine.filter((entry) => entry.state === "working").length;
    const count = `${mine.length} session${mine.length === 1 ? "" : "s"}`;
    const detail = working > 0 ? `${working} of them active` : "all idle";
    (working > 0 ? warn : info)(`"${session.profile}" already has ${count} running (${detail}).`);
    info("  They share one account's limits. `zclaude sessions` shows what is where.");
  } catch (error) {
    debug(`sessions not checked: ${error.message}`);
  }
}

// ----------------------------------------------------------------- commands

/** `zclaude account best`: which account Auto would start a session on, and the ranking behind it. */
async function cmdPick({ options, env }) {
  const klass = options.class ?? "opus";
  const picked = await pickProfile({ env, klass, force: Boolean(options.force) });
  if (options.json) {
    const accounts = picked.accounts.map((account) => ({
      name: account.name,
      state: account.state,
      tier: account.tier,
      weight: account.weight,
      windows: account.windows,
    }));
    process.stdout.write(
      `${JSON.stringify({ profile: picked.target, reason: picked.reason, klass, accounts }, null, 2)}\n`,
    );
    return EXIT.OK;
  }
  if (!picked.target) info(`Nothing can take ${klass} work: ${picked.reason}.`);
  else info(`${picked.target}: ${picked.reason}.`);
  return EXIT.OK;
}

function optionalClaude(env) {
  try {
    return requireClaude({ env });
  } catch {
    return null;
  }
}

/** A context window as a person reads it, from whatever number we have. */

/**
 * Every model each provider currently has.
 *
 * Asked rather than remembered. This used to print a hardcoded table filtered
 * by a Z.ai key, which meant a model released last week was invisible and a
 * machine with no Z.ai plan got an error instead of an answer.
 */
async function gatherStatus({ options, env, cwd }) {
  const layered = await loadLayeredConfig({ cwd, env });
  const bin = optionalClaude(env);
  const { profileSummaries } = await profileCommands();
  const [version, named, tiers] = await Promise.all([
    bin ? claudeVersion(bin) : null,
    profileSummaries(env),
    claudeSettingsTiers({ env, cwd }),
  ]);
  const overriding = tiers
    .map((tier) => ({
      tier: tier.tier,
      path: tier.path,
      keys: SESSION_KEYS.filter((key) => Object.hasOwn(tier.block, key)),
    }))
    .filter((entry) => entry.keys.length > 0);
  const inheritedConfigDir =
    typeof env.CLAUDE_CONFIG_DIR === "string" && env.CLAUDE_CONFIG_DIR.trim() ? env.CLAUDE_CONFIG_DIR.trim() : null;
  return {
    zclaude: VERSION,
    claude: { path: bin, version },
    layered,
    models: resolveModels({ flags: flagModels(options), env, layered }),
    named,
    conflicts: overriding,
    inheritedConfigDir,
    home: zclaudeHome(env),
  };
}

function statusJson(status) {
  return {
    zclaude: status.zclaude,
    claude: status.claude,
    home: status.home,
    config: {
      project: {
        path: status.layered.project.path,
        exists: status.layered.project.exists,
        values: status.layered.project.values,
      },
      user: { path: status.layered.user.path, exists: status.layered.user.exists, values: status.layered.user.values },
    },
    zaiModels: status.models,
    profiles: status.named,
    inheritedConfigDir: status.inheritedConfigDir,
    claudeSettingsConflicts: status.conflicts,
  };
}

function statusText(status, describeShare) {
  const grey = (text) => paint(text, "grey", process.stdout);
  const label = (text) => grey(text.padEnd(12));
  const { layered, models, claude } = status;
  const describeFile = (record) =>
    record.exists ? `${record.path} (${Object.keys(record.values).length} keys)` : `${record.path} (missing)`;
  const modelLine = (slot, name) =>
    `${label(name)}${slot.padEnd(9)}${models[slot].padEnd(18)} ${grey(`(${models.sources[slot]})`)}`;
  const lines = [
    `${label("zclaude")}${status.zclaude} ${grey(status.home)}`,
    `${label("claude")}${claude.path ? `${claude.path}${claude.version ? ` (${claude.version})` : ""}` : "not found"}`,
    `${label("config")}project ${describeFile(layered.project)}`,
    `${label("")}user    ${describeFile(layered.user)}`,
    modelLine("primary", "z.ai models"),
    modelLine("subagent", ""),
    modelLine("fast", ""),
    status.named.length === 0 ? `${label("profiles")}none yet; \`zclaude account add\` makes one` : null,
    ...status.named.map(
      (profile, index) =>
        `${label(index === 0 ? "profiles" : "")}${profile.name} ${grey(`${profile.provider} · ${profile.account} · shares ${describeShare(profile.share)}`)}`,
    ),
    `${label("log")}${logFilePath() ?? "disabled"}`,
    status.inheritedConfigDir
      ? `${label("config dir")}${status.inheritedConfigDir} ${grey("(inherited from this shell: your default Claude Code login is not visible here)")}`
      : null,
    ...status.conflicts.map(
      (entry) =>
        `${label("settings")}${entry.path} (${entry.tier}) env block sets ${entry.keys.join(", ")} ${grey("(applied over this session's environment)")}`,
    ),
  ];
  return `${lines.filter(Boolean).join("\n")}\n`;
}

async function cmdStatus(context) {
  const status = await gatherStatus(context);
  const { describeShare } = await profileCommands();
  process.stdout.write(
    context.options.json ? `${JSON.stringify(statusJson(status), null, 2)}\n` : statusText(status, describeShare),
  );
  return EXIT.OK;
}

/** Show the latest run log so a failed run can be examined after the fact. */
function cmdLog({ options, env }) {
  const [latest] = listLogs(env);
  if (!latest) {
    process.stderr.write(`No run logs yet (looked in ${logsDirFor(env)}).\n`);
    return EXIT.USAGE;
  }
  if (options.pathOnly) {
    process.stdout.write(`${latest}\n`);
    return EXIT.OK;
  }
  const entries = readLog(latest);
  if (options.json) {
    process.stdout.write(`${JSON.stringify(entries, null, 2)}\n`);
    return EXIT.OK;
  }
  process.stdout.write(`${paint(latest, "grey", process.stdout)}\n`);
  for (const entry of entries) process.stdout.write(`${formatEntry(entry)}\n`);
  return EXIT.OK;
}

function logsDirFor(env) {
  return dirname(listLogs(env)[0] ?? join(zclaudeHome(env), "logs", "x"));
}

async function cmdVersion({ env }) {
  const bin = optionalClaude(env);
  const claude = bin ? ((await claudeVersion(bin)) ?? bin) : "not found";
  process.stdout.write(`zclaude ${VERSION}\nclaude ${claude}\n`);
  return EXIT.OK;
}

/** The commands that work without Claude Code installed: help, the version, and zclaude's own update, info and removal. */
// The kill switch is among them: turning zclaude off must never depend on anything else being right.
const WITHOUT_CLAUDE = new Set(["help", "version", "self", "off", "on", "mode"]);

/**
 * One entry per command word, each loading its own module when it runs. A
 * group's handler names the module it lives in, so `zclaude sync` never loads
 * the router and a launch loads neither.
 */
const groups = () => import("./command-groups.js");
const COMMAND_HANDLERS = {
  help: cmdHelp,
  version: cmdVersion,
  use: async (context) => (await import("./account-commands.js")).cmdUse(context),
  pin: async (context) => (await import("./account-commands.js")).cmdPin(context),
  account: async (context) =>
    (await groups()).cmdAccountGroup(context, { zaiLogin: zaiSignIn, interactive: isInteractive(), best: cmdPick }),
  usage: async (context) =>
    (await profileCommands()).cmdProfile(
      { ...context, options: { ...context.options, usage: true, args: ["list"] } },
      { zaiLogin: zaiSignIn, interactive: isInteractive() },
    ),
  sessions: async (context) => (await import("./session-commands.js")).cmdSessions(context),
  router: async (context) =>
    (await import("./router-commands.js")).cmdRouterGroup(context, { interactive: isInteractive() }),
  sync: async (context) => (await import("./sync-commands.js")).cmdSyncGroup(context, { interactive: isInteractive() }),
  setup: async (context) => (await groups()).cmdSetupGroup(context),
  self: async (context) => {
    const self = await import("./self-commands.js");
    return (await groups()).cmdSelfGroup(context, {
      info: cmdStatus,
      log: cmdLog,
      update: self.cmdSelfUpdate,
      uninstall: self.cmdSelfUninstall,
      install: self.cmdSelfInstall,
      services: self.cmdSelfServices,
    });
  },
  exec: cmdExec,
  off: async (context) => (await import("./kill-switch.js")).cmdOff(context),
  on: async (context) =>
    (await import("./kill-switch.js")).cmdOn(context, {
      routerOn: async (inner) => (await import("./router-commands.js")).cmdRouterGroup(inner, { interactive: false }),
    }),
  mode: async (context) => (await import("./mode-commands.js")).cmdMode(context),
  api: async (context) => (await groups()).cmdApiGroup(context, COMMAND_HANDLERS),
  launch: cmdLaunch,
};

export function main(argv, { env = process.env, cwd = process.cwd() } = {}) {
  let parsed;
  try {
    parsed = parseArgs(argv);
  } catch (error) {
    configureLogger({ env, argv });
    log.error("cli", "argument parsing failed", { error });
    throw error;
  }
  // `self log` reads the previous run's log, so it must not start one of its own.
  const readingLog = parsed.command === "self" && parsed.options.args?.[0] === "log";
  // The editor polls `api` every few seconds; a run log for each would push
  // the launches worth reading out of the ones kept. A verb that changes
  // something turns its log back on (command-groups.js API_VERBS). ZCLAUDE_LOG
  // naming a file, or --log-file, logs them all.
  const editorCall = parsed.command === "api" && !env.ZCLAUDE_LOG && !parsed.options.logFile;
  if (!readingLog) {
    configureLogger({
      env,
      argv,
      level: parsed.options.logLevel,
      file: parsed.options.logFile,
      disabled: Boolean(parsed.options.noLog) || editorCall,
    });
  }
  setVerbose(Boolean(parsed.options.verbose));
  setQuiet(Boolean(parsed.options.quiet));
  log.info("cli", "command", { command: parsed.command, options: parsed.options, passthrough: parsed.passthrough });
  const handler = COMMAND_HANDLERS[parsed.command] ?? cmdLaunch;
  // zclaude does nothing without Claude Code, so every command but help, the
  // version and zclaude's own self-maintenance says so at once (a path lookup,
  // no process started). The editor reads the same refusal through `api`.
  if (!WITHOUT_CLAUDE.has(parsed.command)) requireClaude({ env });
  return handler({ ...parsed, env, cwd });
}
