// The two shims that make every claude on the machine follow `zclaude use`.
//
// `~/.zclaude/bin/claude` sits first on PATH, so a plain `claude` typed in any
// terminal starts through zclaude. `~/.zclaude/bin/claude-vscode-wrapper` is
// what Claude Code's editor extension starts its sessions through, set as its
// `claudeCode.claudeProcessWrapper` user setting (vscode/settings.js), which it
// reads for every session it starts, so no editor needs a reload.
// Both hand over to `zclaude exec`, which picks the account (an inherited
// config directory, a folder pin, then the active account) and runs the real
// claude on it. Neither shim holds any logic, so updating zclaude updates them.

import { chmod, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { existsSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { zclaudeHome } from "./config.js";
import { usageError } from "./errors.js";
import { canonicalConfigDir } from "./profiles/paths.js";
import { pointEditorsAt } from "./vscode/settings.js";

const RC_MARKER = "# zclaude: claude follows `zclaude use`";
const TERMINAL_SHIM = "claude";
const WRAPPER_SHIM = "claude-vscode-wrapper";

/** Where the shims live. */
export function shimDir(env = process.env) {
  return canonicalConfigDir(join(zclaudeHome(env), "bin"));
}

export function wrapperPath(env = process.env) {
  return join(shimDir(env), WRAPPER_SHIM);
}

/** Whether `path` is one of the shims, so nothing ever runs a shim as the real claude. */
export function isShim(path, env = process.env) {
  return Boolean(path) && dirname(canonicalConfigDir(resolve(path))) === shimDir(env);
}

/** PATH without the shim directory: what `zclaude exec` searches for the real claude. */
export function pathWithoutShims(path, env = process.env) {
  const dir = shimDir(env);
  return String(path ?? "")
    .split(delimiter)
    .filter((entry) => entry && canonicalConfigDir(resolve(entry)) !== dir)
    .join(delimiter);
}

const quote = (value) => `'${String(value).replaceAll("'", `'\\''`)}'`;

/**
 * The shim text. It names the Node that installed it and zclaude's entry file
 * directly, because an editor started from the dock has a PATH with neither on
 * it; the bash runner is the fallback when that Node has since gone.
 */
export function shimScript({ wrapper, node, entry, runner }) {
  const mode = wrapper ? "exec --wrapper --" : "exec --";
  return [
    "#!/bin/sh",
    "# Written by zclaude. Starts claude on the account `zclaude use` chose; `zclaude setup shims --remove` removes it.",
    `node=${quote(node)}`,
    `entry=${quote(entry)}`,
    `if [ -x "$node" ] && [ -f "$entry" ]; then exec "$node" "$entry" ${mode} "$@"; fi`,
    `exec ${quote(runner)} ${mode} "$@"`,
    "",
  ].join("\n");
}

export function installedEntry() {
  const entry = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));
  return { entry, runner: join(dirname(dirname(entry)), "zclaude") };
}

/**
 * A path to this Node that survives an upgrade. process.execPath is the real
 * file, which a package manager keeps under a versioned directory (Homebrew's
 * Cellar) that the next upgrade deletes; a link on PATH that resolves to the
 * same file keeps working after it.
 */
export function stableNode(execPath, env = process.env) {
  const real = (path) => {
    try {
      return realpathSync(path);
    } catch {
      return null;
    }
  };
  const target = real(execPath);
  for (const dir of pathWithoutShims(env.PATH, env).split(delimiter)) {
    const candidate = join(dir, "node");
    if (candidate !== execPath && target && real(candidate) === target) return candidate;
  }
  return execPath;
}

function rcFiles(env) {
  const home = env.HOME || homedir();
  return [".zshrc", ".bashrc"].map((name) => join(home, name)).filter((path) => existsSync(path));
}

function rcLine(env) {
  return `export PATH=${JSON.stringify(shimDir(env))}:"$PATH" ${RC_MARKER}`;
}

async function withoutMarker(path) {
  const text = await readFile(path, "utf8").catch(() => null);
  if (text === null) return null;
  return text
    .split("\n")
    .filter((line) => !line.includes(RC_MARKER))
    .join("\n");
}

/** Write both shims and put the shim directory first on PATH in the shell rc files. */
export async function installShims({ env = process.env, platform = process.platform, node = process.execPath } = {}) {
  if (platform === "win32") throw usageError("The claude shims are for macOS and Linux.");
  const dir = shimDir(env);
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const { entry, runner } = installedEntry();
  const stable = stableNode(node, env);
  /** @type {[string, boolean][]} */
  const shims = [
    [TERMINAL_SHIM, false],
    [WRAPPER_SHIM, true],
  ];
  for (const [name, wrapper] of shims) {
    const path = join(dir, name);
    await writeFile(path, shimScript({ wrapper, node: stable, entry, runner }), { mode: 0o755 });
    await chmod(path, 0o755);
  }
  const rc = [];
  for (const path of rcFiles(env)) {
    const rest = await withoutMarker(path);
    const body = rest === "" || rest.endsWith("\n") ? rest : `${rest}\n`;
    await writeFile(path, `${body}${rcLine(env)}\n`);
    rc.push(path);
  }
  const editors = await pointEditorsAt(wrapperPath(env), { env, platform });
  return { dir, wrapper: wrapperPath(env), rc, editors };
}

/** Remove both shims, the rc lines that put them on PATH, and the editors' wrapper setting. */
export async function uninstallShims({ env = process.env, platform = process.platform } = {}) {
  const editors = await pointEditorsAt(null, { env, platform });
  await rm(join(shimDir(env), TERMINAL_SHIM), { force: true });
  await rm(join(shimDir(env), WRAPPER_SHIM), { force: true });
  const rc = [];
  for (const path of rcFiles(env)) {
    const text = await readFile(path, "utf8");
    if (!text.includes(RC_MARKER)) continue;
    await writeFile(path, await withoutMarker(path));
    rc.push(path);
  }
  return { rc, editors };
}

/**
 * Where the shims stand: written, and whether the shell asking already finds
 * the terminal shim before any other claude.
 */
export function shimStatus({ env = process.env } = {}) {
  const dir = shimDir(env);
  const terminal = existsSync(join(dir, TERMINAL_SHIM));
  const wrapper = existsSync(join(dir, WRAPPER_SHIM));
  const first = String(env.PATH ?? "")
    .split(delimiter)
    .filter(Boolean)
    .find((entry) => existsSync(join(entry, TERMINAL_SHIM)));
  return {
    installed: terminal && wrapper,
    dir,
    wrapper: wrapper ? wrapperPath(env) : null,
    onPath: Boolean(first) && canonicalConfigDir(resolve(first)) === dir,
  };
}
