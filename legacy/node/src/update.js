// Version checks and self-update. The version number increases on every
// commit, so "newer than mine" is a plain semver comparison against the
// package.json on GitHub (or the npm registry once published).

import { execFile, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { readFile, readlink, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { join, sep } from "node:path";

import { flag, VERSION, zclaudeHome } from "./config.js";
import { request } from "./http.js";
import { log } from "./logger.js";
import { readState, writeState, writeTextAtomic } from "./store.js";
import { spawnable } from "./win-spawn.js";

const REPO = "gramini-tech/zclaude";
// npm installs from a tarball URL rather than the git spec: a git install
// needs npm to "prepare" the package, and when script running is disabled npm
// leaves a symlink into its cache instead of a real installation.
export const GITHUB_SPEC = `https://codeload.github.com/${REPO}/tar.gz/refs/heads/main`;
// The contents API answers with the file as it is on the branch right now.
// raw.githubusercontent serves the same file from a cache that holds it for
// several minutes, ignores a no-cache header and is keyed by path, so a query
// string does not get around it: measured on 2026-09-17, raw still said 0.2.12
// while the API already said 0.2.13. The API alone is asked: its limit is 60
// an hour per address, against a check made once a day, and a day it refuses
// is a day without the notice.
const API_PACKAGE_URL = `https://api.github.com/repos/${REPO}/contents/package.json?ref=main`;
export const INSTALLER_URL = "https://gramini-tech.github.io/zclaude/install";
const CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;

/** Positive when a is newer than b. */
export function compareVersions(a, b) {
  const parse = (value) =>
    String(value ?? "0")
      .split(".")
      .map((part) => Math.trunc(Number(part)) || 0);
  const [x, y] = [parse(a), parse(b)];
  for (let i = 0; i < Math.max(x.length, y.length); i += 1) {
    const diff = (x[i] ?? 0) - (y[i] ?? 0);
    if (diff !== 0) return diff;
  }
  return 0;
}

/**
 * Fetch the latest published version, or null when unreachable.
 * @param {{fetchImpl?: typeof fetch, timeoutMs?: number, now?: number}} [options]
 */
export function fetchLatestVersion({ fetchImpl, timeoutMs = 2500 } = {}) {
  return versionFrom({
    url: API_PACKAGE_URL,
    headers: { Accept: "application/vnd.github.raw" },
    timeoutMs,
    fetchImpl,
  });
}

async function versionFrom({ url, headers, timeoutMs, fetchImpl }) {
  try {
    const response = await request({ url, headers, timeoutMs, fetchImpl });
    if (!response.ok) return null;
    const version = response.json?.version;
    return typeof version === "string" && /^\d+\.\d+\.\d+/u.test(version) ? version : null;
  } catch {
    return null;
  }
}

/**
 * At most once a day, look for a newer version. Returns the newer version
 * string or null. Never throws and never blocks longer than the timeout.
 * @param {{env?: NodeJS.ProcessEnv, now?: number, fetchImpl?: typeof fetch, current?: string}} [options]
 */
export async function checkForUpdate({ env = process.env, now = Date.now(), fetchImpl, current = VERSION } = {}) {
  if (flag(env, "ZCLAUDE_NO_UPDATE_CHECK") || env.CI) return null;
  const state = await readState(env);
  const last = Number(state.lastUpdateCheck) || 0;
  // The check is throttled to once a day: a launch must not wait on the
  // network. A remembered version that is not newer than this one simply
  // yields no notice, which the comparison below already handles.
  let latest = typeof state.latestVersion === "string" ? state.latestVersion : null;
  if (now - last >= CHECK_INTERVAL_MS) {
    latest = await fetchLatestVersion({ fetchImpl });
    log.debug("cli", "update check", { latest, current });
    await writeState({ lastUpdateCheck: now, latestVersion: latest ?? state.latestVersion ?? null }, env).catch(
      () => {},
    );
  }
  return latest && compareVersions(latest, current) > 0 ? latest : null;
}

/**
 * How zclaude got onto this machine, judged by where the running script
 * lives: "installer" (~/.zclaude/app from install.sh), "npm" (global prefix
 * or an npx cache) or "checkout" (a git clone).
 */
export function detectInstallKind({ scriptPath = process.argv[1], env = process.env, home = homedir() } = {}) {
  const forced = String(env.ZCLAUDE_INSTALL_KIND ?? "")
    .trim()
    .toLowerCase();
  if (["installer", "npm", "checkout"].includes(forced)) return forced;
  let real = scriptPath ?? "";
  try {
    real = realpathSync(real);
  } catch {
    // keep the raw path
  }
  // Both sides resolved: a HOME reached through a symlink (macOS's /var is
  // /private/var) would otherwise read the installer's own copy as a checkout.
  const configured = env.ZCLAUDE_INSTALL_DIR || join(zclaudeHome(env), "app");
  let resolved = configured;
  try {
    resolved = realpathSync(configured);
  } catch {
    // not installed here
  }
  if ([configured, resolved].some((dir) => real.startsWith(join(dir, sep)))) return "installer";
  const viaNpm =
    real.includes(`${sep}_npx${sep}`) ||
    real.includes(`${sep}node_modules${sep}zclaude${sep}`) ||
    real.startsWith(join(home, ".npm-global", sep));
  return viaNpm ? "npm" : "checkout";
}

/** npm's command: a batch file on Windows, which only spawnable can start (win-spawn.js). */
export const NPM = process.platform === "win32" ? "npm.cmd" : "npm";

/**
 * Run a program with the terminal attached and resolve its exit code. Every
 * zclaude spawn of npm or of an installed zclaude goes through here or
 * programOutput: on Windows both are batch files, which Node refuses to start
 * without a shell (`spawn EINVAL`, which broke `self update` there), and a bare
 * `shell: true` joins the arguments unquoted.
 * @param {string} bin
 * @param {readonly string[]} args
 * @param {NodeJS.ProcessEnv} env
 * @returns {Promise<number>}
 */
export function runProgram(bin, args, env) {
  const how = spawnable(bin, args);
  return new Promise((resolve, reject) => {
    const child = spawn(how.command, how.args, {
      stdio: "inherit",
      env,
      windowsVerbatimArguments: how.windowsVerbatimArguments,
    });
    child.on("error", reject);
    child.on("exit", (code) => resolve(code ?? 1));
  });
}

/**
 * A program's trimmed standard output, or null when it fails or cannot start.
 * @param {string} bin
 * @param {readonly string[]} args
 * @param {NodeJS.ProcessEnv} env
 * @param {{timeout?: number, execFileImpl?: Function, platform?: NodeJS.Platform}} [options]
 * @returns {Promise<string | null>}
 */
export function programOutput(bin, args, env, { timeout = 15_000, execFileImpl = execFile, platform } = {}) {
  const how = spawnable(bin, args, platform ? { platform } : {});
  return new Promise((resolve) => {
    execFileImpl(
      how.command,
      how.args,
      { env, timeout, windowsHide: true, windowsVerbatimArguments: how.windowsVerbatimArguments },
      (error, stdout) => resolve(error ? null : String(stdout).trim()),
    );
  });
}

/** Where npm puts global commands, or null when npm cannot be asked. */
/**
 * @param {Function} [execFileImpl]
 * @param {NodeJS.ProcessEnv} [env]
 */
export async function npmBinDir(execFileImpl = execFile, env = process.env) {
  const prefix = await programOutput(NPM, ["prefix", "-g"], env, { execFileImpl });
  return prefix ? join(prefix, process.platform === "win32" ? "" : "bin") : null;
}

/** Re-run the install path that matches this installation. */
export function selfUpdate({ env = process.env, kind = detectInstallKind({ env }), npmSpec = GITHUB_SPEC } = {}) {
  log.info("cli", "self-update", { kind, npmSpec });
  if (kind === "installer") {
    return runProgram("bash", ["-c", `curl -fsSL "${INSTALLER_URL}" | bash`], {
      ...env,
      ZCLAUDE_INSTALL_NO_CLAUDE: "1",
    });
  }
  if (kind === "npm") return runProgram(NPM, ["install", "-g", npmSpec], env);
  return null;
}

/** The comment install.sh puts on the PATH line it adds to a shell profile. */
const INSTALLER_PATH_MARK = "# added by the zclaude installer";

/**
 * Remove what install.sh put on this machine: the app and its private Node
 * (inside the home, so they go even with --keep-config), the command's link
 * in ~/.local/bin or ~/bin, and the PATH line it added to a shell profile.
 * Run last: this process's own files go with the app, and every module the
 * uninstall needs is loaded by then.
 * @param {{env?: NodeJS.ProcessEnv, home?: string}} [options]
 */
async function removeInstallerFiles({ env = process.env, home = homedir() } = {}) {
  const appDir = env.ZCLAUDE_INSTALL_DIR || join(zclaudeHome(env), "app");
  const links = [join(home, ".local", "bin", "zclaude"), join(home, "bin", "zclaude")];
  const profiles = [".zshrc", ".bashrc", ".bash_profile", ".profile"].map((name) => join(home, name));
  await Promise.all([
    ...links.map(async (link) => {
      const target = await readlink(link).catch(() => null);
      if (target?.startsWith(appDir)) await rm(link, { force: true });
    }),
    ...profiles.map(async (path) => {
      const text = await readFile(path, "utf8").catch(() => null);
      if (!text?.includes(INSTALLER_PATH_MARK)) return;
      const kept = text.split("\n").filter((line) => !line.includes(INSTALLER_PATH_MARK));
      await writeTextAtomic(path, kept.join("\n"));
    }),
  ]);
  await Promise.all([appDir, join(zclaudeHome(env), "node")].map((dir) => rm(dir, { recursive: true, force: true })));
}

/**
 * Remove the installation itself: npm's global package, or install.sh's files.
 * @returns {Promise<number | null>} an exit code, or null for a git checkout
 */
export async function selfUninstall({ env = process.env, kind = detectInstallKind({ env }) } = {}) {
  log.info("cli", "self-uninstall", { kind });
  if (kind === "installer") {
    await removeInstallerFiles({ env });
    return 0;
  }
  if (kind === "npm") return runProgram(NPM, ["uninstall", "-g", "zclaude"], env);
  return null;
}
