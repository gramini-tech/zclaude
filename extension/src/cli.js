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
const { dirname, join } = require("node:path");

function isExecutable(path, access = accessSync) {
  try {
    access(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * Where zclaude might be. A setting wins; then PATH; then the places the
 * installer and npm put it. VS Code's PATH on macOS is whatever launched it,
 * which for a dock launch is not the shell's, so the fallbacks matter.
 */
function candidatePaths({ env = process.env, platform = process.platform, setting = "" } = {}) {
  const home = env.HOME || homedir();
  const exe = platform === "win32" ? "zclaude.cmd" : "zclaude";
  const fromPath = String(env.PATH || "")
    .split(platform === "win32" ? ";" : ":")
    .filter(Boolean)
    .map((dir) => join(dir, exe));
  return [
    setting.trim(),
    ...fromPath,
    join(home, ".local", "bin", exe),
    join(home, "bin", exe),
    join(home, ".zclaude", "app", "zclaude"),
    join(home, ".npm-global", "bin", exe),
    "/opt/homebrew/bin/zclaude",
    "/usr/local/bin/zclaude",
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
 * The PATH to run zclaude with.
 *
 * The Rust binary needs nothing from PATH, but a Node one (which this
 * extension still meets while both are installed) is a script starting
 * `#!/usr/bin/env node`, and an editor launched from the dock on macOS has
 * `/usr/bin:/bin:/usr/sbin:/sbin`, which has no node on any machine using
 * Homebrew, nvm, volta or fnm. Every call then fails with "env: node: No such
 * file or directory". The binary's own directory goes first: a tool installed
 * by npm sits beside the node that installed it. Then the usual places.
 */
function pathFor(binary, env, platform) {
  if (platform === "win32") return env.PATH;
  const home = env.HOME || homedir();
  const extra = [
    binary ? dirname(binary) : null,
    "/opt/homebrew/bin",
    "/usr/local/bin",
    join(home, ".local", "bin"),
    join(home, ".volta", "bin"),
    join(home, ".zclaude", "node", "bin"),
  ].filter(Boolean);
  const current = String(env.PATH || "")
    .split(":")
    .filter(Boolean);
  return [...new Set([...current, ...extra])].join(":");
}

/**
 * Start a zclaude command that talks back as it goes (`sync on --editor`,
 * `sync login <machine> --editor`): each line it writes on stdout is one JSON
 * event, handed to `onEvent`; `send` writes a line to its stdin (the recovery
 * passphrase). Resolves with the exit code and stderr when it ends.
 * @param {string} binary
 * @param {string[]} args
 * @param {{onEvent: (event: object) => void, env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, spawnImpl?: typeof spawn}} options
 */
function converse(binary, args, { onEvent, env = process.env, platform = process.platform, spawnImpl = spawn }) {
  const child = spawnImpl(binary, args, {
    env: { ...env, PATH: pathFor(binary, env, platform) },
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

module.exports = { candidatePaths, converse, findBinary, pathFor };
