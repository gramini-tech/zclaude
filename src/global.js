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

import { execFile } from "node:child_process";
import { chmod, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { existsSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { offMarkerPath, zclaudeHome } from "./config.js";
import { canonicalConfigDir } from "./profiles/paths.js";
import { pointEditorsAt } from "./vscode/settings.js";
import { AUTO_PICK_SECONDS, TABLE_VERSION, launchTablePath } from "./launch-table.js";

const RC_MARKER = "# zclaude: claude follows `zclaude use`";
const TERMINAL_SHIM = "claude";
const WRAPPER_SHIM = "claude-vscode-wrapper";

/** Run a command, quietly; resolves with whether it succeeded. */
function runQuiet(command, args) {
  return new Promise((_resolve) => {
    execFile(command, args, { windowsHide: true, timeout: 30_000 }, (error) => _resolve({ ok: !error }));
  });
}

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
 * The editor wrapper (and the shape of every shim's way into Node): it names
 * the Node that installed it and zclaude's entry file directly, because an
 * editor started from the dock has a PATH with neither on it; the bash runner
 * is the fallback when that Node has since gone.
 */
export function shimScript({ wrapper, node, entry, runner, table = null, off = null }) {
  if (!wrapper && table) return terminalShim({ node, entry, runner, table, off });
  const mode = wrapper ? "exec --wrapper --" : "exec --";
  return [
    "#!/bin/sh",
    "# Written by zclaude. Starts claude on the account `zclaude use` chose; `zclaude setup shims --remove` removes it.",
    // The kill switch (kill-switch.js): the editor names its own claude first,
    // so with zclaude off that claude starts as the editor asked, without Node.
    ...(wrapper && off ? [`if [ -e ${quote(off)} ] && [ -x "$1" ]; then exec "$@"; fi`] : []),
    `node=${quote(node)}`,
    `entry=${quote(entry)}`,
    `if [ -x "$node" ] && [ -f "$entry" ]; then exec "$node" "$entry" ${mode} "$@"; fi`,
    `exec ${quote(runner)} ${mode} "$@"`,
    "",
  ].join("\n");
}

/**
 * The terminal shim: starts claude itself from the launch table
 * (launch-table.js), in a few milliseconds, and hands anything the table cannot
 * answer to `zclaude exec`: a claude started by a claude, a header or a project
 * env file of the person's own, no table, `auto` with no fresh pick, a router
 * that is not running, a profile the table leaves out (Z.ai).
 */
function terminalShim({ node, entry, runner, table, off = null }) {
  return [
    "#!/bin/sh",
    "# Written by zclaude. Starts claude on the account `zclaude use` chose; `zclaude setup shims --remove` removes it.",
    `node=${quote(node)}`,
    `entry=${quote(entry)}`,
    `table=${quote(table)}`,
    "slow() {",
    '  if [ -x "$node" ] && [ -f "$entry" ]; then exec "$node" "$entry" exec -- "$@"; fi',
    `  exec ${quote(runner)} exec -- "$@"`,
    "}",
    // The kill switch (kill-switch.js): the next claude on PATH that is not
    // this shim, untouched and without Node, so it holds when zclaude is broken.
    ...(off
      ? [
          `if [ -e ${quote(off)} ]; then`,
          "  set -f; zc_ifs=$IFS; IFS=:",
          "  for zc_dir in $PATH; do",
          '    if [ -n "$zc_dir" ] && [ -x "$zc_dir/claude" ] && [ ! -d "$zc_dir/claude" ] && ! [ "$zc_dir/claude" -ef "$0" ]; then',
          '      IFS=$zc_ifs; set +f; exec "$zc_dir/claude" "$@"',
          "    fi",
          "  done",
          '  IFS=$zc_ifs; set +f; slow "$@"',
          "fi",
        ]
      : []),
    'if [ -n "$ZCLAUDE_EXEC_DEPTH" ] || [ -n "$ANTHROPIC_CUSTOM_HEADERS" ] || [ ! -r "$table" ] || [ -e .zclaude/env ]; then slow "$@"; fi',
    '. "$table"',
    `[ "$ZC_V" = ${TABLE_VERSION} ] || slow "$@"`,
    'if [ -n "$CLAUDE_CONFIG_DIR" ]; then exec "$ZC_CLAUDE" "$@"; fi',
    // The physical folder, as pins are kept, without starting a process.
    "cd -P . 2>/dev/null || :",
    'zc_pin "$PWD"',
    "name=$pin",
    '[ -n "$name" ] || name=$ZC_ACTIVE',
    'if [ "$name" = auto ]; then',
    "  name=$ZC_AUTO",
    '  [ -n "$name" ] || slow "$@"',
    `  if [ "$ZC_ROUTED" != 1 ] && [ $(( $(date +%s) - ZC_AUTO_AT )) -ge ${AUTO_PICK_SECONDS} ]; then slow "$@"; fi`,
    "fi",
    'zc_profile "$name" || slow "$@"',
    'if [ "$ZC_ROUTED" = 1 ]; then',
    '  kill -0 "$ZC_ROUTER_PID" 2>/dev/null || slow "$@"',
    "  ANTHROPIC_BASE_URL=$ZC_BASE_URL",
    '  ANTHROPIC_CUSTOM_HEADERS="x-zclaude-token: $ZC_TOKEN',
    'x-zclaude-profile: $name"',
    "  ZCLAUDE_ROUTER=$ZC_PORT",
    "  ENABLE_TOOL_SEARCH=true",
    "  export ANTHROPIC_BASE_URL ANTHROPIC_CUSTOM_HEADERS ZCLAUDE_ROUTER ENABLE_TOOL_SEARCH",
    "fi",
    "ZCLAUDE_EXEC_DEPTH=1",
    "export ZCLAUDE_EXEC_DEPTH",
    'if [ -n "$dir" ]; then CLAUDE_CONFIG_DIR=$dir; export CLAUDE_CONFIG_DIR; fi',
    'if [ -n "$settings" ]; then exec "$ZC_CLAUDE" --settings "$settings" "$@"; fi',
    'exec "$ZC_CLAUDE" "$@"',
    "",
  ].join("\n");
}

/** A value inside a batch `set "..."` or a quoted path: only % is special there. */
const batQuote = (value) => String(value).replaceAll("%", "%%");

/**
 * The Windows shims, as batch files. The terminal one starts claude from the
 * launch table (launch.cmd) and hands the rest to `zclaude exec`, as the POSIX
 * one does; routing and `auto` go to Node here (no cheap liveness check in cmd).
 */
export function windowsShim({ wrapper, node, entry, table, off = null }) {
  const slow = [
    `"${batQuote(node)}" "${batQuote(entry)}" exec ${wrapper ? "--wrapper " : ""}-- %*`,
    "exit /b %errorlevel%",
  ];
  if (wrapper) return ["@echo off", "rem Written by zclaude.", ...slow, ""].join("\r\n");
  return [
    "@echo off",
    "rem Written by zclaude. Starts claude on the account `zclaude use` chose; `zclaude setup shims --remove` removes it.",
    "setlocal",
    `set "ZC_T=${batQuote(table)}"`,
    // The kill switch: `zclaude exec` starts claude untouched (kill-switch.js).
    ...(off ? [`if exist "${batQuote(off)}" goto slow`] : []),
    "if defined ZCLAUDE_EXEC_DEPTH goto slow",
    "if defined ANTHROPIC_CUSTOM_HEADERS goto slow",
    'if not exist "%ZC_T%" goto slow',
    "if exist .zclaude\\env goto slow",
    'call "%ZC_T%"',
    `if not "%ZC_V%"=="${TABLE_VERSION}" goto slow`,
    "if defined CLAUDE_CONFIG_DIR goto run",
    'if "%ZC_ROUTED%"=="1" goto slow',
    'call "%ZC_T%" pin "%CD%"',
    'set "ZC_NAME=%ZC_PIN%"',
    'if not defined ZC_NAME set "ZC_NAME=%ZC_ACTIVE%"',
    'if /i "%ZC_NAME%"=="auto" goto slow',
    'call "%ZC_T%" profile "%ZC_NAME%" || goto slow',
    'set "ZCLAUDE_EXEC_DEPTH=1"',
    'if defined ZC_DIR set "CLAUDE_CONFIG_DIR=%ZC_DIR%"',
    ":run",
    'call "%ZC_CLAUDE%" %*',
    "exit /b %errorlevel%",
    ":slow",
    ...slow,
    "",
  ].join("\r\n");
}

export function installedEntry() {
  const entry = fileURLToPath(new URL("../bin/zclaude.js", import.meta.url));
  return { entry, runner: join(dirname(dirname(entry)), "zclaude") };
}

/** Where Homebrew and the usual installers keep a `node` link that outlives a version directory. */
const STABLE_NODE_DIRS = Object.freeze([
  "/opt/homebrew/bin",
  "/opt/homebrew/opt/node/bin",
  "/usr/local/bin",
  "/usr/local/opt/node/bin",
  "/usr/bin",
]);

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
  // PATH first, then the places package managers keep a stable link: a process
  // started by launchd, systemd or the editor often has none of them on PATH.
  const dirs = [...pathWithoutShims(env.PATH, env).split(delimiter), ...STABLE_NODE_DIRS];
  for (const dir of dirs) {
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

/**
 * Put the shim directory first on the user's own PATH on Windows, through the
 * user environment (never `setx`, which cuts PATH at 1024 characters).
 */
function prependWindowsPath(dir, { run }) {
  const script = [
    "$d = $args[0]",
    "$p = [Environment]::GetEnvironmentVariable('Path', 'User')",
    "$rest = @(($p -split ';') | Where-Object { $_ -and ($_ -ne $d) })",
    "[Environment]::SetEnvironmentVariable('Path', (@($d) + $rest) -join ';', 'User')",
  ].join("; ");
  return run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script, dir]);
}

/** Write both shims and put the shim directory first on PATH (shell rc files, or the Windows user PATH). */
export async function installShims({
  env = process.env,
  platform = process.platform,
  node = process.execPath,
  run = runQuiet,
} = {}) {
  const dir = shimDir(env);
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const { entry, runner } = installedEntry();
  const stable = stableNode(node, env);
  if (platform === "win32") return installWindowsShims({ env, dir, node: stable, entry, run });
  /** @type {[string, boolean][]} */
  const shims = [
    [TERMINAL_SHIM, false],
    [WRAPPER_SHIM, true],
  ];
  for (const [name, wrapper] of shims) {
    const path = join(dir, name);
    const script = shimScript({
      wrapper,
      node: stable,
      entry,
      runner,
      table: launchTablePath(env, platform),
      off: offMarkerPath(env),
    });
    await writeFile(path, script, {
      mode: 0o755,
    });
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

/** The Windows shims (batch files), the user PATH, and the editors' wrapper setting. */
async function installWindowsShims({ env, dir, node, entry, run }) {
  const table = launchTablePath(env, "win32");
  const off = offMarkerPath(env);
  await writeFile(join(dir, `${TERMINAL_SHIM}.cmd`), windowsShim({ wrapper: false, node, entry, table, off }));
  const wrapper = join(dir, `${WRAPPER_SHIM}.cmd`);
  await writeFile(wrapper, windowsShim({ wrapper: true, node, entry, table }));
  const path = await prependWindowsPath(dir, { run });
  const editors = await pointEditorsAt(wrapper, { env, platform: "win32" });
  return { dir, wrapper, rc: path.ok ? ["the Windows user PATH"] : [], editors };
}

/** Remove both shims, the rc lines that put them on PATH, and the editors' wrapper setting. */
export async function uninstallShims({ env = process.env, platform = process.platform } = {}) {
  const editors = await pointEditorsAt(null, { env, platform });
  for (const name of [TERMINAL_SHIM, WRAPPER_SHIM, `${TERMINAL_SHIM}.cmd`, `${WRAPPER_SHIM}.cmd`]) {
    await rm(join(shimDir(env), name), { force: true });
  }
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
export function shimStatus({ env = process.env, platform = process.platform } = {}) {
  const dir = shimDir(env);
  // Windows has batch files (claude.cmd); looking for the POSIX names there
  // read installed shims as missing, so `zclaude off` recorded none and `on`
  // put none back (lt2, 20 Dec 2026).
  const suffix = platform === "win32" ? ".cmd" : "";
  const terminalName = `${TERMINAL_SHIM}${suffix}`;
  const wrapperFile = join(dir, `${WRAPPER_SHIM}${suffix}`);
  const terminal = existsSync(join(dir, terminalName));
  const wrapper = existsSync(wrapperFile);
  const first = String(env.PATH ?? "")
    .split(platform === "win32" ? ";" : delimiter)
    .filter(Boolean)
    .find((entry) => existsSync(join(entry, terminalName)));
  return {
    installed: terminal && wrapper,
    dir,
    wrapper: wrapper ? wrapperFile : null,
    onPath: Boolean(first) && canonicalConfigDir(resolve(first)) === dir,
  };
}
