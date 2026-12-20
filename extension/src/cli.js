// Finding zclaude and running the two commands that need a channel of their own.
//
// The extension knows nothing about credentials, Keychains or config files.
// Its reads and writes go to the daemon's API over HTTP (api.js); the binary
// itself is run only for what needs a terminal-style channel: `sync on` and
// `sync login` (JSON lines out, the passphrase on stdin), a sign-in, adding an
// account or an update, each of which the sync or command-line side serves.
// That keeps exactly one implementation of the risky parts, and it means this
// file can be tested without VS Code.

"use strict";

const { spawn } = require("node:child_process");
const { accessSync, constants } = require("node:fs");
const { homedir } = require("node:os");
const { join } = require("node:path");

const { zclaudeHome } = require("./api.js");

function isExecutable(path, access = accessSync) {
  try {
    access(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * Where zclaude might be, in the order the Rust installer leaves it findable
 * (rust/src/admin/install.rs and layout.rs): the setting; PATH; the managed
 * install at `<ZCLAUDE_HOME>/bin/zclaude`; a link in `~/.local/bin` or `~/bin`,
 * which `install_self` makes when one of them is on PATH; Homebrew. VS Code's
 * PATH on macOS is whatever launched it, which for a dock launch is not the
 * shell's, so the fallbacks matter.
 */
function candidatePaths({ env = process.env, platform = process.platform, setting = "" } = {}) {
  const home = env.HOME || env.USERPROFILE || homedir();
  const exe = platform === "win32" ? "zclaude.exe" : "zclaude";
  const fromPath = String(env.PATH || "")
    .split(platform === "win32" ? ";" : ":")
    .filter(Boolean)
    .map((dir) => join(dir, exe));
  const homebrew = platform === "win32" ? [] : ["/opt/homebrew/bin/zclaude", "/usr/local/bin/zclaude"];
  return [
    setting.trim(),
    ...fromPath,
    join(zclaudeHome(env), "bin", exe),
    join(home, ".local", "bin", exe),
    join(home, "bin", exe),
    ...homebrew,
  ].filter(Boolean);
}

/** The first candidate that exists and can be run, or null. */
function findBinary(options = {}) {
  const access = options.access ?? accessSync;
  for (const candidate of candidatePaths(options)) {
    if (isExecutable(candidate, access)) return candidate;
  }
  return null;
}

/**
 * Start a zclaude command that talks back as it goes (`sync on --editor`,
 * `sync login <machine> --editor`): each line it writes on stdout is one JSON
 * event, handed to `onEvent`; `send` writes a line to its stdin (the recovery
 * passphrase). Resolves with the exit code and stderr when it ends.
 * @param {string} binary
 * @param {string[]} args
 *
 * The Rust binary finds what it runs in the editor's own PATH, as the daemon does.
 * @param {{onEvent: (event: object) => void, env?: NodeJS.ProcessEnv, spawnImpl?: typeof spawn}} options
 */
function converse(binary, args, { onEvent, env = process.env, spawnImpl = spawn }) {
  const child = spawnImpl(binary, args, {
    env: { ...env },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
  let pending = "";
  let stderr = "";
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    pending += chunk;
    for (let at = pending.indexOf("\n"); at !== -1; at = pending.indexOf("\n")) {
      const line = pending.slice(0, at).trim();
      pending = pending.slice(at + 1);
      if (!line) continue;
      try {
        onEvent(JSON.parse(line));
      } catch {
        // A line that is not an event is not one; the run log has it.
      }
    }
  });
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  const ended = new Promise((resolve) => {
    child.on("error", (error) => resolve({ code: -1, stderr: error.message }));
    child.on("close", (code) => resolve({ code: code ?? -1, stderr }));
  });
  return {
    send: (line) => {
      if (child.stdin.writable) child.stdin.write(`${line}\n`);
    },
    stop: () => child.kill(),
    ended,
  };
}

module.exports = { converse, findBinary };
