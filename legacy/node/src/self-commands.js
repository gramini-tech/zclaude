// `zclaude self install`, `self update` and `self uninstall`: zclaude managing
// its own installation, whichever way it was installed.

import { execFile } from "node:child_process";
import { readFile, rm } from "node:fs/promises";
import { delimiter, dirname, join } from "node:path";

import { CONSOLE_KEYS_URL, VERSION, zclaudeHome } from "./config.js";
import { EXIT, usageError, ZclaudeError } from "./errors.js";
import { configureLogger, log, logsDir } from "./logger.js";
import { forgetAllProfiles } from "./profile-commands.js";
import { uninstall as unschedule } from "./renew/schedule.js";
import { refreshDaemon, uninstallDaemon } from "./router/daemon.js";
import { refreshRenewal } from "./renew-commands.js";
import { SYNC_SERVICE } from "./sync/service.js";
import { KEYS_SERVICE } from "./sync/keys-agent.js";
import { installShims, shimStatus, uninstallShims } from "./global.js";
import { isOff } from "./kill-switch.js";
import { readState } from "./store.js";
import { debug, info, success, warn } from "./ui/log.js";
import {
  compareVersions,
  detectInstallKind,
  fetchLatestVersion,
  GITHUB_SPEC,
  INSTALLER_URL,
  NPM,
  npmBinDir,
  programOutput,
  runProgram,
  selfUninstall,
  selfUpdate,
} from "./update.js";
import {
  findEditors,
  installedVersion as editorExtensionVersion,
  packagedVersion,
  uninstallEverywhere as uninstallExtension,
} from "./vscode/index.js";

/**
 * Install zclaude globally with npm, so `npx github:gramini-tech/zclaude self install`
 * leaves a plain `zclaude` command behind. Uses the npm registry when this
 * package is published there, GitHub otherwise.
 */
export async function cmdSelfInstall({ env }) {
  const spec = await npmSpec(env);
  info(`Installing ${spec} globally with npm`);
  log.info("cli", "self-install", { spec });
  let code;
  try {
    code = await runProgram(NPM, ["install", "-g", spec], env);
  } catch (error) {
    throw usageError(
      `Could not run npm (${error.message}).`,
      "Install Node.js 20.17+ first, or use the curl installer from the README.",
    );
  }
  if (code !== 0) {
    throw new ZclaudeError(`npm install -g exited with ${code}.`, {
      exitCode: EXIT.INTERNAL,
      hint: "If this was a permissions error, point npm at a user prefix: npm config set prefix ~/.npm-global (and add ~/.npm-global/bin to PATH).",
    });
  }
  const verified = await verifyGlobalInstall(env);
  log.info("cli", "self-install verified", verified);
  if (!verified.ok)
    throw new ZclaudeError("The global install did not produce a working command.", {
      exitCode: EXIT.INTERNAL,
      hint: verified.note,
    });
  success(verified.note);
  // The new global command writes its own services and shims, as `self update` has it do.
  await refreshFromNpm(env);
  return EXIT.OK;
}

/**
 * The parts of an installation that do not live under ~/.zclaude: Keychain
 * items, a scheduled job, and the editor extension. Removing the directory
 * would leave every one of them behind.
 */
async function removeEverythingOutsideTheHome(env) {
  const unscheduled = await unschedule({ env });
  if (unscheduled.removed.length > 0) info(`Removed the renewal schedule: ${unscheduled.removed.join(", ")}.`);
  // What zclaude put outside its own directory goes too: the router service,
  // and the claude shims with their PATH line and editor setting.
  const daemon = await uninstallDaemon({ env });
  if (daemon.removed) info(`Removed the router service (${daemon.path}).`);
  const syncService = await SYNC_SERVICE.uninstall({ env }).catch(() => ({ removed: false, path: "" }));
  await KEYS_SERVICE.uninstall({ env }).catch(() => {});
  if (syncService.removed) info(`Removed the sync service (${syncService.path}).`);
  const shims = await uninstallShims({ env });
  for (const path of shims.rc) info(`Took the PATH line out of ${path}.`);
  const editors = await uninstallExtension({ env }).catch(() => []);
  for (const result of editors) {
    if (result.removed) info(`Removed the status bar item from ${result.editor.label}.`);
  }
}

export async function cmdSelfUninstall({ options, env }) {
  const kind = detectInstallKind({ env });
  const keepConfig = Boolean(options.keepConfig);

  // --keep-config keeps the profiles, so it keeps their logins too: a kept
  // profile signed out would only be a profile to sign in to again.
  if (!keepConfig) {
    const profiles = await forgetAllProfiles(env);
    if (profiles.forgotten.length > 0) info(`Signed out of: ${profiles.forgotten.join(", ")}.`);
    if (profiles.profiles.length > 0)
      info(`Removing ${profiles.profiles.length} profile director${profiles.profiles.length === 1 ? "y" : "ies"}.`);
    await removeEverythingOutsideTheHome(env);
  }

  if (kind === "checkout") {
    info("This is a git checkout: delete the clone and any symlink you made to it.");
  } else {
    info(`Removing the ${kind === "npm" ? "npm" : "script"} installation of zclaude`);
    const code = await selfUninstall({ env, kind });
    if (code !== 0) throw new ZclaudeError(`The uninstall exited with ${code}.`, { exitCode: EXIT.INTERNAL });
    if (kind === "npm") {
      const binDir = await npmBinDir(execFile, env);
      if (binDir) await rm(join(binDir, "zclaude"), { force: true }).catch(() => {});
    }
  }

  const home = zclaudeHome(env);
  if (keepConfig) {
    info(`Kept ${home} (settings, logs).`);
  } else {
    // Stop writing the run log before its directory disappears.
    configureLogger({ env, disabled: true });
    await rm(home, { recursive: true, force: true }).catch((error) =>
      warn(`Could not remove ${home}: ${error.message}`),
    );
    info(`Removed ${home}.`);
  }
  success("zclaude is gone from this machine.");
  info(`The API key still exists on your Z.ai account. Revoke it at ${CONSOLE_KEYS_URL} if you no longer need it.`);
  return EXIT.OK;
}

async function npmSpec(env) {
  const published = await programOutput(NPM, ["view", "zclaude", "version"], env);
  return published && /^\d+\.\d+\.\d+/u.test(published) ? "zclaude@latest" : GITHUB_SPEC;
}

function withoutTrailingSlash(path) {
  let out = String(path);
  while (out.length > 1 && out.endsWith("/")) out = out.slice(0, -1);
  return out;
}

function onPath(dir, env) {
  const entries = String(env.PATH ?? "")
    .split(delimiter)
    .filter(Boolean)
    .map((entry) => withoutTrailingSlash(entry));
  return entries.includes(withoutTrailingSlash(dir));
}

/**
 * Confirm the command npm just installed is really there and runnable, then
 * say exactly what to do next. A global install that leaves a dangling link
 * (npm does this for git specs it cannot prepare) is reported as a failure.
 */
async function verifyGlobalInstall(env) {
  const binDir = await npmBinDir(execFile, env);
  if (!binDir) return { ok: true, note: "Run `zclaude` from any directory." };
  const command = join(binDir, process.platform === "win32" ? "zclaude.cmd" : "zclaude");
  const version = (await programOutput(command, ["--version"], env, { timeout: 20_000 }))?.split("\n", 1)[0] ?? null;
  if (!version) {
    return {
      ok: false,
      note: `npm reported success but ${command} does not run. Install with the script instead:\n  curl -fsSL ${INSTALLER_URL} | bash`,
    };
  }
  if (!onPath(binDir, env)) {
    return {
      ok: true,
      note: `${version} installed. Add npm's bin directory to your PATH to use it:\n  export PATH="${binDir}:$PATH"`,
    };
  }
  return { ok: true, note: `${version} installed. Run \`zclaude\` from any directory.` };
}

/** What `self services` says for each outcome; nothing for a service left as it was. */
const REFRESHED = Object.freeze({
  restarted: (name) => debug(`${name}: restarted onto this installation`),
  rewritten: (name) =>
    success(
      name === "shims"
        ? "shims: installed, so every claude follows zclaude"
        : `${name}: rewritten for this installation`,
    ),
  failed: (name, result) => warn(`${name}: could not be rewritten${result.detail ? ` (${result.detail.trim()})` : ""}`),
});

/** One line for what `self services` did to one service. */
function sayRefreshed(name, result) {
  REFRESHED[result.state]?.(name, result);
}

/**
 * `zclaude self services`, which install.sh, `self install` and `self update`
 * run with the code they just put down: every service and schedule already on
 * the machine is rewritten to run this installation, so one written by an
 * older zclaude (another Node path, an entry that leans on PATH, a checkout)
 * cannot keep running stale or failing; no absent service is added, no current
 * one touched. The claude shims are put in by default (ensureShims).
 * Not listed in the help: people never need to type it.
 * @param {{env: NodeJS.ProcessEnv, options?: {json?: boolean}, platform?: NodeJS.Platform}} context
 */
export async function cmdSelfServices({ env, options = {}, platform = process.platform }) {
  const logDir = logsDir(env);
  const results = {
    router: await refreshDaemon({ env, platform, logDir }),
    sync: await SYNC_SERVICE.refresh({ env, platform, logDir }),
    keys: await KEYS_SERVICE.refresh({ env, platform, logDir }),
    renewal: await refreshRenewal({ env, platform }),
    shims: await ensureShims({ env, platform }),
  };
  if (options.json) process.stdout.write(`${JSON.stringify(results, null, 2)}\n`);
  else for (const [name, result] of Object.entries(results)) sayRefreshed(name, result);
  log.info("cli", "services refreshed", Object.fromEntries(Object.entries(results).map(([k, v]) => [k, v.state])));
  return Object.values(results).some((result) => result.state === "failed") ? EXIT.INTERNAL : EXIT.OK;
}

/**
 * The claude shims, which every install puts in by default so plain `claude`
 * and the editors' Claude Code go through zclaude and its router. Written
 * again when present, since they name this installation's Node and entry. Left
 * out while the kill switch is off (it took them away and `zclaude on` puts
 * them back) and on a machine where they were removed by hand.
 */
async function ensureShims({ env, platform }) {
  if (isOff(env)) return { state: "off" };
  if ((await readState(env)).shimsDeclined === true) return { state: "declined" };
  const before = shimStatus({ env, platform }).installed;
  const done = await installShims({ env, platform });
  return { state: before ? "current" : "rewritten", detail: done.rc.length === 0 ? "no shell rc file found" : null };
}

/** Run the freshly installed npm zclaude's `self services`, so the new code writes the services. */
async function refreshFromNpm(env) {
  const binDir = await npmBinDir(execFile, env);
  if (!binDir) return;
  const zclaude = join(binDir, process.platform === "win32" ? "zclaude.cmd" : "zclaude");
  await runProgram(zclaude, ["self", "services"], env).catch((error) =>
    warn(`Services not refreshed (${error.message}). Run \`zclaude self services\`.`),
  );
}

/** Update in place, using whichever install path put zclaude here. */
export async function cmdSelfUpdate({ options, env }) {
  const latest = await fetchLatestVersion();
  if (!latest) warn("Could not reach GitHub to look up the newest version; trying the update anyway.");
  else if (compareVersions(latest, VERSION) <= 0 && !options.force) {
    success(`zclaude ${VERSION} is already the newest version.`);
    info("If you know a newer one was just pushed, `zclaude self update --force` installs it anyway.");
    return EXIT.OK;
  } else if (latest && compareVersions(latest, VERSION) <= 0)
    info(`Reinstalling zclaude from main (forced; GitHub's version lookup still says ${latest})`);
  else if (latest) info(`Updating zclaude ${VERSION} -> ${latest}${options.force ? " (forced)" : ""}`);
  const kind = detectInstallKind({ env });
  const code = await selfUpdate({ env, kind, npmSpec: await npmSpec(env) });
  if (code === null) {
    info("This is a git checkout: run `git pull && npm install` to update it.");
    return EXIT.OK;
  }
  if (code !== 0) throw new ZclaudeError(`The ${kind} update exited with ${code}.`, { exitCode: EXIT.INTERNAL });
  const installed = await installedVersion({ env, kind });
  if (!installed) {
    success("Updated. Run `zclaude --version` in a new terminal to confirm.");
    return EXIT.OK;
  }
  if (installed === VERSION) {
    warn(
      `The update finished but ${installed} is still what is installed. Open a new terminal, or run \`zclaude self update --force\`.`,
    );
    return EXIT.OK;
  }
  // install.sh refreshes the services itself; npm runs no script of ours, so the new binary is asked here.
  if (kind === "npm") await refreshFromNpm(env);
  success(`Updated to ${installed}. Open a new terminal to use it.`);
  await mentionStaleExtension(env);
  return EXIT.OK;
}

/**
 * An update replaces the packaged vsix; the copy inside the editor stays where
 * it is. Saying so costs one line and saves a confusing afternoon.
 */
async function mentionStaleExtension(env) {
  try {
    const packaged = await packagedVersion();
    if (!packaged) return;
    const editors = await findEditors({ env });
    const states = await Promise.all(editors.map((editor) => editorExtensionVersion(editor, { env })));
    const stale = states.some((state) => state.state === "installed" && state.version !== packaged);
    if (stale) info(`The VS Code status bar item is older than ${packaged}. Update it with \`zclaude setup editor\`.`);
  } catch (error) {
    debug(`extension version not checked: ${error.message}`);
  }
}

/**
 * The version sitting on disk after an update, read from the package it just
 * installed. Reporting what actually landed beats telling someone to go and
 * check for themselves.
 */
/** Where `npm install -g` put zclaude, given npm's global bin directory. */
export function globalPackageDir(binDir, platform = process.platform) {
  return platform === "win32"
    ? join(binDir, "node_modules", "zclaude")
    : join(dirname(binDir), "lib", "node_modules", "zclaude");
}

async function installedVersion({ env, kind }) {
  const binDir = kind === "npm" ? await npmBinDir(execFile, env) : null;
  const roots = [
    kind === "installer" ? env.ZCLAUDE_INSTALL_DIR || join(zclaudeHome(env), "app") : null,
    // npm's global packages: <prefix>/lib/node_modules on POSIX (binDir is <prefix>/bin), <prefix>\node_modules on Windows (binDir is the prefix).
    binDir ? globalPackageDir(binDir) : null,
  ].filter(Boolean);
  for (const root of roots) {
    try {
      const raw = await readFile(join(root, "package.json"), "utf8");
      const version = JSON.parse(raw)?.version;
      if (typeof version === "string") return version;
    } catch {
      // try the next candidate
    }
  }
  return null;
}
