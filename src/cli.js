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
  overridingAuthVars,
  requireClaude,
  runClaude,
} from "./claude.js";
import { claudeSettingsTiers, describeConflicts, SESSION_KEYS, settingsConflicts } from "./claude-settings.js";
import { flag, VERSION, zaiConfig, zclaudeHome } from "./config.js";
import { EXIT, InterruptedError, usageError } from "./errors.js";
import { configureLogger, formatEntry, listLogs, log, logFilePath, readLog } from "./logger.js";
import { pick } from "./accounts/rank.js";
import { inventory } from "./accounts/inventory.js";
import {
  addProfileInteractively,
  cmdProfile,
  describeShare,
  launchContext,
  profileSummaries,
  signInProfile,
} from "./profile-commands.js";
import { cmdRenewGroup } from "./renew-commands.js";
import { cmdRouterGroup } from "./router-commands.js";
import { cmdSelfInstall, cmdSelfUninstall, cmdSelfUpdate } from "./self-commands.js";
import { cmdVscodeGroup } from "./vscode-commands.js";
import { findProfile, listProfiles, takeProfileArgument } from "./profiles.js";
import { DEFAULT_CREDENTIAL_SERVICE } from "./profiles/keychain-name.js";
import { defaultLoginDir } from "./profiles/launch.js";
import { OWN_COMMANDS } from "./profiles/paths.js";
import { allSessions, byProfile, liveSessions } from "./sessions/index.js";
import { cmdSessions } from "./session-commands.js";
import { getRegistered } from "./profiles/registry.js";
import {
  extraEnv,
  fileConfiguresModels,
  loadLayeredConfig,
  MANAGED_KEYS,
  projectEnvPath,
  resolveModels,
  resolveProfileDefault,
  userSettingsPath,
  writeSettingsFile,
} from "./settings.js";
import { readState, writeState } from "./store.js";
import { printBanner } from "./ui/banner.js";
import { debug, info, mask, paint, setQuiet, setVerbose, success, warn } from "./ui/log.js";
import { chooseProfile } from "./ui/menu.js";
import { chooseProfileWithUsage } from "./ui/profile-menu.js";
import { createUsageStore } from "./usage/store.js";
import { chooseSaveLocation, confirmChoice, knownModels, runModelWizard } from "./ui/wizard.js";
import { checkForUpdate } from "./update.js";
import { listAllModels } from "./router/catalogue.js";
import { loadRouterConfig } from "./router/config.js";
import { ensureRouter } from "./router/service.js";
import { fetchQuota, formatQuota, quotaExhausted } from "./zai.js";
import { resolveZaiKey, zaiSignIn } from "./zai-login.js";

// ------------------------------------------------------------------ parsing

export const COMMAND_NAMES = OWN_COMMANDS;
const COMMANDS = new Set(COMMAND_NAMES);
/** `zclaude add work` is `zclaude profile add work`, and so on. */
const PROFILE_SHORTCUTS = Object.freeze({ add: "add", remove: "remove", list: "list", rename: "rename" });
// Commands that take their own subcommand and names, collected into options.args.
const COMMAND_GROUPS = new Set(["profile", "renew", "vscode", "router", ...Object.keys(PROFILE_SHORTCUTS)]);
const VALUE_FLAGS = Object.freeze({
  "--profile": "profile",
  "--provider": "provider",
  "--share": "share",
  "--email": "email",
  "--log-level": "logLevel",
  "--class": "class",
  "--log-file": "logFile",
  "--model": "model",
  "--subagent-model": "subagentModel",
  "--fast-model": "fastModel",
  "--port": "port",
  "-n": "number",
});
const BOOL_FLAGS = Object.freeze({
  "--no-banner": "noBanner",
  "--reconfigure": "reconfigure",
  "--customize": "reconfigure",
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
  "--usage": "usage",
  "--no-usage": "noUsage",
  "--rebind": "rebind",
  "--sso": "sso",
  "--console": "console",
  "--print": "print",
  "--session-only": "sessionOnly",
  "--machine-wide": "machineWide",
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
    if (arg === "-h" || arg === "--help") return { command: "help", options, passthrough };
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

export const HELP = `zclaude ${VERSION} — several Claude Code accounts side by side, and one session across them

Usage
  zclaude                                      pick a profile from the menu, then launch claude
  zclaude <profile> [claude args...]           launch that profile straight away
  zclaude auto [claude args...]                launch the Anthropic profile with the most room
  zclaude claude [claude args...]              launch your default login, unchanged
  zclaude --profile <name> [claude args...]    the same as naming it first
  zclaude -- [claude args...]                  pass everything after -- to claude

Profiles (each is its own Claude Code config directory and its own login)
  zclaude add [name] [--provider anthropic|zai] [--share all|config|history|none] [--no-login]
  zclaude list [--usage] [--json]              names, accounts, and how much of each plan is left
  zclaude remove [name] [--yes] [--force]      delete a profile, its login and its directory
  zclaude rename <old> <new>                   change a profile's name; its login stays
  zclaude profile show <name> [--json]         everything about one profile
  zclaude profile login <name> [--rebind]      sign that profile in (again)
  zclaude profile logout <name>                sign that profile out
  zclaude profile rebind <name>                tie a profile to the account it holds now
  zclaude profile shell <name>                 a subshell where plain \`claude\` is that profile
  zclaude profile env <name>                   the exports, for scripts
  zclaude profile doctor [--fix]               check every profile and this shell
  zclaude pick [--class <c>] [--json]          which profile Auto would launch, and why

Everything else
  zclaude router status [--json]               where each class of model goes, and whether one is serving
  zclaude router on [--yes] [--session-only]   route sessions started by zclaude; asks you to accept the
                                               account risk first (see README); --machine-wide is refused
  zclaude router off                           stop routing new launches
  zclaude router route <class> [target...]     send a class somewhere; one target pins it there
  zclaude router models [--json] [--force]     what each provider publishes now
  zclaude router serve [--port n]              be the router in this terminal
  zclaude router stop                          stop the one that is serving
  zclaude router log [-n 50] [--json]          what it has served lately, metadata only
  zclaude router open [--print]                open the local page (single-use link, loopback only)
  zclaude router config [show|path|init]       the route table: ~/.zclaude/router.json
  zclaude renew status [--json]                is the token renewal scheduled, and what it did last
  zclaude renew install                        schedule it
  zclaude renew uninstall                      remove the schedule
  zclaude renew run                            renew now; this is what the scheduler calls
  zclaude vscode install                       put the status bar item into the editors found here
  zclaude vscode uninstall                     take it out again
  zclaude vscode status [--json]               which editors have it, and at which version
  zclaude sessions [--json]                    what is running, on which profile
  zclaude status [--json]                      versions, config files and every profile
  zclaude models [--json] [--force]            every model each provider currently has
  zclaude log [--json] [--path]                the latest run log (post-mortem)
  zclaude self-update [--force]                update the way it was installed
  zclaude self-install                         install globally with npm (e.g. from npx)
  zclaude self-uninstall [--keep-config]       remove zclaude, its profiles and their logins

zclaude never changes your default Claude Code login. Each profile signs in
inside its own directory, so a login made anywhere else, \`claude /login\` included,
cannot disturb a profile, and no profile can disturb it.

Arguments
  A profile name, or --, ends zclaude's options: everything after it is claude's,
  including flags zclaude also defines. "zclaude work --verbose" passes --verbose to
  claude; "zclaude --verbose work" keeps it. Bare words that are not profiles are
  claude's too, so "zclaude mcp list" reaches claude unchanged.

Options (before any claude argument or profile name)
  --provider <name>            add: anthropic or zai
  --share <what>               add: all (default), config, history or none
  --no-login                   add: create the profile without signing in
  --sso, --console, --email    passed to \`claude auth login\` for an Anthropic profile
  --api-key                    Z.ai sign-in: paste a key instead of the browser flow
  --no-browser, --paste        Z.ai sign-in: print the URL; paste the redirect back
  --rebind                     profile login: accept an account other than the one the profile is for
  --yes                        remove: do not ask (--force also removes one in use); router on: accept the risk
  --reconfigure                Z.ai launch: run the model wizard again (alias --customize)
  --model <id>                 primary model (Z.ai profile; forwarded to claude otherwise)
  --subagent-model <id>        Z.ai subagent model
  --fast-model <id>            Z.ai haiku-class helper model
  --usage                      list: fetch how much of each plan is used
  --port <n>                   router serve: listen on this port
  --class <c>                  pick: the class of work to rank for (default opus)
  -n <count>                   router log: how many entries
  --no-usage                   menu: skip the usage lookup and its network calls
  --force                      self-update: install anyway; list --usage: skip the cache; remove: even in use
  --print, --session-only      router open: print the link; router on: this session only
  --machine-wide               router on: refused, and says why
  --json, --path, --fix        machine-readable output; log: just the path; doctor: relink
  --no-banner                  skip the splash
  --verbose, --quiet           more, or only warnings and errors, on the terminal
  --log-level <level>          run-log detail: error, warn, info, debug (default), trace, off
  --log-file <path>, --no-log  where the run log goes, or none
  -h, --help                   this help (\`zclaude -- --help\` for claude's)
  -V, --version                zclaude and claude versions

Files
  ~/.zclaude/profiles.json     the profiles you added, and where each one lives
  ~/.zclaude/profiles/<name>/  each profile's directory; home/ is its CLAUDE_CONFIG_DIR
  ~/.zclaude/settings          user defaults (dotenv, no secrets)
  ./.zclaude/env               project choices, safe to commit
  ~/.zclaude/router.json       the route table

Environment
  ZCLAUDE_PROFILE              default profile (skips the menu)
  ZAI_API_KEY                  a key for \`zclaude add <name> --provider zai\` without a terminal
  ZCLAUDE_HOME                 zclaude's directory (default ~/.zclaude)
  ZCLAUDE_CLAUDE_BIN           path to claude
  ZCLAUDE_NO_USAGE, ZCLAUDE_NO_SESSIONS, ZCLAUDE_NO_BANNER, ZCLAUDE_NO_UPDATE_CHECK
  ZCLAUDE_NO_KEYCHAIN, ZCLAUDE_NO_NATIVE_CALLBACK, ZCLAUDE_LOGIN_TIMEOUT
  ZCLAUDE_LOG_LEVEL, ZCLAUDE_LOG_CATEGORIES, ZCLAUDE_LOG=off|<path>, ZCLAUDE_LOG_DIR, ZCLAUDE_LOG_KEEP
`;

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
async function resolveSettingsConflict({ env, childEnv, cwd, interactive, outranked = null }) {
  const found = await settingsConflicts({ childEnv, cwd, outranked });
  if (found.length === 0) return;
  log.warn("config", "settings env block overrides the session", found);
  const files = found.map((entry) => `${entry.path} (${entry.tier})`).join(", ");
  const explanation = `${files} ${found.length === 1 ? "has an env block" : "have env blocks"} that Claude Code applies over the environment zclaude sets:\n${describeConflicts(found).join("\n")}`;
  if (flag(env, "ZCLAUDE_ALLOW_SETTINGS_OVERRIDE")) {
    warn(`${explanation}\nContinuing because ZCLAUDE_ALLOW_SETTINGS_OVERRIDE is set.`);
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
      if (profile.id === "claude")
        return {
          name: "claude",
          provider: "anthropic",
          dir: defaultLoginDir(env),
          credentialService: DEFAULT_CREDENTIAL_SERVICE,
        };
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
    ? await chooseProfileWithUsage(profiles, { defaultId: state.lastProfile, store, usageEnabled, busy })
    : { id: await chooseProfile(profiles, { defaultId: state.lastProfile }), action: "launch" };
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
  // a reason to ask rather than to fail; a wrong --profile is still an error.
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
        "Name one (`zclaude work`), pass --profile, or set ZCLAUDE_PROFILE.",
      );
    const state = await readState(env);
    const usageEnabled = usageWanted({ options, env, interactive });
    // The fetch starts before the prompt and is never awaited: the list has to
    // be on screen and usable while the numbers are still arriving.
    const store = usageEnabled ? createUsageStore(usageRecords(profiles, env), { env }) : null;
    store?.load().catch((error) => debug(`usage not loaded: ${error.message}`));
    const busy = flag(env, "ZCLAUDE_NO_SESSIONS")
      ? new Map()
      : await allSessions({ env })
          .then(byProfile)
          .catch((error) => {
            debug(`sessions not read: ${error.message}`);
            return new Map();
          });
    const picked = await askWhichProfile({ profiles, store, usageEnabled, busy, state, env, interactive });
    profileId = picked.id;
    if (picked.added) current = await listProfiles(env);
    await writeState({ lastProfile: profileId }, env).catch((error) => debug(`state not saved: ${error.message}`));
  }
  const profile = findProfile(current, profileId);
  log.info("profile", "profile selected", { id: profileId, known: Boolean(profile), via });
  if (!profile)
    throw usageError(`Unknown profile "${profileId}".`, `Available: ${current.map((item) => item.id).join(", ")}`);
  if (profile.meta) return resolveAuto({ profiles: current, env, interactive });
  debug(`Profile: ${profile.id}`);
  return profile;
}

async function cmdLaunch({ options, passthrough, env, cwd }) {
  const bin = requireClaude({ env });
  const interactive = isInteractive();
  const layered = await loadLayeredConfig({ cwd, env });
  reportWarnings(layered);
  if (interactive && !options.noBanner && !flag(env, "ZCLAUDE_NO_BANNER")) printBanner({ env });

  if (interactive) {
    const newer = await checkForUpdate({ env });
    if (newer) info(`zclaude ${newer} is available (you have ${VERSION}). Update with: zclaude self-update`);
  }
  // `zclaude work` is `zclaude --profile work`; anything that is not a profile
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
  const extra = extraEnv(layered);
  // A registered profile brings its own config directory; the default login
  // brings none, and must not, because setting CLAUDE_CONFIG_DIR at all moves
  // Claude Code off the default login.
  const record = profile.configDir ? await getRegistered(profile.id, env) : null;
  // A Z.ai profile points at one endpoint with one key, so there is nothing for
  // the router to choose between.
  const routing = profile.zai ? null : await maybeRoute({ env, interactive });
  const prepared = record ? await launchContext(record, env, { inject: routing?.inject ?? null }) : null;
  const session = describeSession({ profile, prepared, env, cwd, routed: Boolean(routing) });
  const context = { bin, profile, prepared, routing, session, claudeInput: shortcut.args, options, extra, env, cwd };

  if (!profile.zai) return launchAnthropic({ ...context, interactive });
  const credential = await resolveZaiKey({ options, env, interactive, profile: profile.id });
  return launchZai({ ...context, layered, interactive, credential });
}

/** The Anthropic path: build the child environment, check it, and hand over. */
async function launchAnthropic(one) {
  const { bin, profile, prepared, routing, session, options, env, cwd, interactive } = one;
  const args = [
    ...(prepared?.claudeArgs ?? []),
    ...(options.model ? ["--model", options.model] : []),
    ...one.claudeInput,
  ];
  const extra = { ...one.extra, ...routing?.inject };
  const childEnv = prepared
    ? buildProfileEnv({ baseEnv: env, configDir: prepared.configDir, extra })
    : buildPlainEnv({ baseEnv: env, extra });
  if (prepared)
    await resolveSettingsConflict({ env, childEnv, cwd, interactive, outranked: routing?.outranked ?? null });
  reportInheritedAuth(childEnv, profile, routing);
  await warnIfBusy(session, env, interactive);
  try {
    return await runClaude(bin, args, childEnv, { session, trackerEnv: env });
  } finally {
    // A router this launch started belongs to this launch. One it adopted keeps
    // serving whoever else is using it.
    await routing?.close();
  }
}

/**
 * Start or adopt a router for this launch, when the route table asks for one.
 *
 * Three variables reach the child, and each earns its place. The base URL and
 * the token are how Claude Code finds the router and proves it was launched by
 * zclaude. ZCLAUDE_ROUTER is an ownership marker: a session can tell it is
 * routed without guessing from a URL, and a mismatch with the running router is
 * a fault somebody can name.
 *
 * ENABLE_TOOL_SEARCH goes with them because a non-first-party base URL turns
 * MCP tool search off, and losing it silently on a large server set is the kind
 * of regression that gets blamed on the model.
 *
 * Failing to start one is never fatal. The launch continues unrouted, which is
 * exactly how it behaved before any of this existed.
 */
async function maybeRoute({ env, interactive }) {
  const { config, warnings } = await loadRouterConfig({ env });
  if (!config.enabled) return null;
  if (interactive) for (const warning of warnings) warn(warning);

  let started;
  try {
    started = await ensureRouter({ env });
  } catch (error) {
    warn(`The router did not start, so this session goes straight to Anthropic: ${error.message}`);
    log.warn("router", "launch continued unrouted", { error });
    return null;
  }
  const inject = {
    ANTHROPIC_BASE_URL: started.url,
    ANTHROPIC_AUTH_TOKEN: started.token,
    ZCLAUDE_ROUTER: String(new URL(started.url).port),
    ENABLE_TOOL_SEARCH: "true",
  };
  log.info("router", "session routed", { url: started.url, adopted: started.adopted });
  if (interactive) {
    info(`Routing through ${started.url}${started.adopted ? "" : " (started for this session)"}.`);
  }
  return {
    inject,
    // These are written into the --settings tier, which outranks every tier
    // the conflict check reads, so a user settings file naming an endpoint is
    // not a conflict here even though it looks like one.
    outranked: new Set(["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN"]),
    close: started.close,
  };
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
  await resolveSettingsConflict({ env, childEnv, cwd, interactive });
  info(`Launching claude on ${models.primary} (subagents: ${models.subagent}, fast: ${models.fast})`);
  await warnIfBusy(session, env, interactive);
  return runClaude(bin, [...prepared.claudeArgs, ...claudeInput], childEnv, { session, trackerEnv: env });
}

/** What the session list will show for this run. */
function describeSession({ profile, prepared, env, cwd, routed = false }) {
  return {
    profile: profile.id,
    account: profile.description ?? null,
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
async function warnIfBusy(session, env, interactive) {
  if (!interactive || flag(env, "ZCLAUDE_NO_SESSIONS")) return;
  try {
    const sessions = await liveSessions({ env });
    const mine = sessions.filter((entry) => entry.profile === session.profile);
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

function cmdProfileGroup(context) {
  return cmdProfile(context, { zaiLogin: zaiSignIn, interactive: isInteractive() });
}

/** `zclaude add work` and friends: the profile group with the subcommand filled in. */
function profileShortcut(command) {
  return (context) =>
    cmdProfileGroup({
      ...context,
      options: { ...context.options, args: [PROFILE_SHORTCUTS[command], ...(context.options.args ?? [])] },
    });
}

/** `zclaude pick`: which profile Auto would launch, and the ranking behind it. */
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
function windowText(size) {
  if (!Number.isFinite(size) || size <= 0) return "";
  return size >= 1_000_000 ? "1M context" : `${Math.round(size / 1000)}K context`;
}

/**
 * Every model each provider currently has.
 *
 * Asked rather than remembered. This used to print a hardcoded table filtered
 * by a Z.ai key, which meant a model released last week was invisible and a
 * machine with no Z.ai plan got an error instead of an answer.
 */
async function cmdModels({ env, options }) {
  const all = await listAllModels({ env, force: Boolean(options.force) });
  if (options.json) {
    process.stdout.write(`${JSON.stringify(all, null, 2)}\n`);
    return EXIT.OK;
  }
  const grey = (text) => paint(text, "grey", process.stdout);
  // Sized from the content: model ids run from "glm-5" to
  // "claude-sonnet-4-5-20250929", and a fixed guess breaks on the long ones.
  const every = Object.values(all).flatMap((catalogue) => catalogue.models);
  const width = Math.max(...every.map((model) => model.id.length), 8);
  for (const [provider, catalogue] of Object.entries(all)) {
    const note = catalogue.source === "live" ? `${catalogue.models.length} models` : catalogue.detail;
    process.stdout.write(`${provider}  ${grey(`(${catalogue.source}${note ? `: ${note}` : ""})`)}\n`);
    for (const model of catalogue.models) {
      const released = model.releasedAt ? model.releasedAt.slice(0, 10) : "";
      const label = model.label === model.id ? "" : model.label;
      const tail = [label, released].filter(Boolean).join("  ");
      const line = `  ${model.id.padEnd(width)}  ${windowText(model.contextWindow).padEnd(11)}`;
      process.stdout.write(`${tail ? `${line}  ${grey(tail)}` : line.trimEnd()}\n`);
    }
    if (catalogue.models.length === 0) process.stdout.write(`  ${grey("nothing to list")}\n`);
  }
  return EXIT.OK;
}

async function gatherStatus({ options, env, cwd }) {
  const layered = await loadLayeredConfig({ cwd, env });
  const bin = optionalClaude(env);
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

function statusText(status) {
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
    status.named.length === 0 ? `${label("profiles")}none yet; \`zclaude add\` makes one` : null,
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
  process.stdout.write(context.options.json ? `${JSON.stringify(statusJson(status), null, 2)}\n` : statusText(status));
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

const COMMAND_HANDLERS = {
  help: () => {
    process.stdout.write(HELP);
    return EXIT.OK;
  },
  version: cmdVersion,
  status: cmdStatus,
  models: cmdModels,
  log: cmdLog,
  pick: cmdPick,
  "self-install": cmdSelfInstall,
  "self-update": cmdSelfUpdate,
  "self-uninstall": cmdSelfUninstall,
  profile: cmdProfileGroup,
  ...Object.fromEntries(Object.keys(PROFILE_SHORTCUTS).map((command) => [command, profileShortcut(command)])),
  renew: cmdRenewGroup,
  router: (context) => cmdRouterGroup(context, { interactive: isInteractive() }),
  vscode: cmdVscodeGroup,
  sessions: cmdSessions,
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
  if (parsed.command !== "log") {
    configureLogger({
      env,
      argv,
      level: parsed.options.logLevel,
      file: parsed.options.logFile,
      disabled: Boolean(parsed.options.noLog),
    });
  }
  setVerbose(Boolean(parsed.options.verbose));
  setQuiet(Boolean(parsed.options.quiet));
  log.info("cli", "command", { command: parsed.command, options: parsed.options, passthrough: parsed.passthrough });
  const handler = COMMAND_HANDLERS[parsed.command] ?? cmdLaunch;
  return handler({ ...parsed, env, cwd });
}
