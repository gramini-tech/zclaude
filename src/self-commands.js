// `zclaude self install`, `self update` and `self uninstall`: zclaude managing
// its own installation, whichever way it was installed.

import { execFile, spawn } from "node:child_process";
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
import { uninstallShims } from "./global.js";
import { debug, info, success, warn } from "./ui/log.js";
import {
  compareVersions,
  detectInstallKind,
  fetchLatestVersion,
  GITHUB_SPEC,
  INSTALLER_URL,
  npmBinDir,
  selfUninstall,
  selfUpdate,
} from "./update.js";
import {
  findEditors,
  installedVersion as editorExtensionVersion,
  packagedVersion,
  uninstallEverywhere as uninstallExtension,
} from "./vscode/index.js";

function runNpm(args, env) {
  const npm = process.platform === "win32" ? "npm.cmd" : "npm";
  return new Promise((resolve, reject) => {
    const child = spawn(npm, args, { stdio: "inherit", env, shell: process.platform === "win32" });
    child.on("error", reject);
    child.on("exit", (code) => resolve(code ?? 1));
  });
}

function npmOutput(args, env) {
  const npm = process.platform === "win32" ? "npm.cmd" : "npm";
  return new Promise((resolve) => {
    execFile(
      npm,
      args,
      { env, timeout: 15_000, windowsHide: true, shell: process.platform === "win32" },
      (error, stdout) => {
        resolve(error ? null : String(stdout).trim());
      },
    );
  });
}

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
    code = await runNpm(["install", "-g", spec], env);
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
  const published = await npmOutput(["view", "zclaude", "version"], env);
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
  const version = await new Promise((resolve) => {
    execFile(command, ["--version"], { env, timeout: 20_000, windowsHide: true }, (error, stdout) => {
      resolve(error ? null : String(stdout).trim().split("\n", 1)[0]);
    });
  });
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

/**
 * `zclaude self services`, which install.sh and `self update` run with the
 * code they just put down: every service and schedule already on the machine
 * is rewritten to run this installation, so one written by an older zclaude
 * (another Node path, an entry that leans on PATH, a checkout) cannot keep
 * running stale or failing. Nothing absent is added, nothing current touched.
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
  };
  if (options.json) process.stdout.write(`${JSON.stringify(results, null, 2)}\n`);
  else
    for (const [name, result] of Object.entries(results)) {
      if (result.state === "rewritten") success(`${name}: rewritten for this installation`);
      else if (result.state === "failed")
        warn(`${name}: could not be rewritten${result.detail ? ` (${result.detail.trim()})` : ""}`);
    }
  log.info("cli", "services refreshed", Object.fromEntries(Object.entries(results).map(([k, v]) => [k, v.state])));
  return Object.values(results).some((result) => result.state === "failed") ? EXIT.INTERNAL : EXIT.OK;
}

/** Run the freshly installed npm zclaude's `self services`, so the new code writes the services. */
async function refreshFromNpm(env) {
  const binDir = await npmBinDir(execFile, env);
  if (!binDir) return;
  const zclaude = join(binDir, process.platform === "win32" ? "zclaude.cmd" : "zclaude");
  await new Promise((resolve) => {
    const child = spawn(zclaude, ["self", "services"], { stdio: "inherit", env, shell: process.platform === "win32" });
    child.on("error", (error) => {
      warn(`Services not refreshed (${error.message}). Run \`zclaude self services\`.`);
      resolve();
    });
    child.on("exit", resolve);
  });
}

/** Update in place, using whichever install path put zclaude here. */
export async function cmdSelfUpdate({ options, env }) {
  const latest = await fetchLatestVersion();
  if (!latest) warn("Could not reach GitHub to look up the newest version; trying the update anyway.");
  else if (compareVersions(latest, VERSION) <= 0 && !options.force) {
    success(`zclaude ${VERSION} is already the newest version.`);
    info("If you know a newer one was just pushed, `zclaude self update --force` installs it anyway.");
    return EXIT.OK;
  } else if (latest) info(`Updating zclaude ${VERSION} -> ${latest}${options.force ? " (forced)" : ""}`);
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
async function installedVersion({ env, kind }) {
  const binDir = kind === "npm" ? await npmBinDir(execFile, env) : null;
  const roots = [
    kind === "installer" ? env.ZCLAUDE_INSTALL_DIR || join(zclaudeHome(env), "app") : null,
    binDir ? join(dirname(binDir), "lib", "node_modules", "zclaude") : null,
    binDir ? join(binDir, "..", "lib", "node_modules", "zclaude") : null,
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
