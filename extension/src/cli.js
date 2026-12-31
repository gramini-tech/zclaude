// Finding cdeck's binary.
//
// The extension knows nothing about credentials, Keychains or config files.
// Its reads and writes go to the daemon's API over HTTP (api.js); the binary
// itself is run only in a terminal: a sign-in, adding an account, an update.
// That keeps exactly one implementation of the risky parts, and it means this
// file can be tested without VS Code.

"use strict";

const { accessSync, constants } = require("node:fs");
const { homedir } = require("node:os");
const { join } = require("node:path");

const { cdeckHome } = require("./api.js");

function isExecutable(path, access = accessSync) {
  try {
    access(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * Where cdeck might be, in the order the Rust installer leaves it findable
 * (rust/src/admin/install.rs and layout.rs): the setting; PATH; the managed
 * install at `<CDECK_HOME>/bin/cdeck`; a link in `~/.local/bin` or `~/bin`,
 * which `install_self` makes when one of them is on PATH; Homebrew. VS Code's
 * PATH on macOS is whatever launched it, which for a dock launch is not the
 * shell's, so the fallbacks matter.
 */
function candidatePaths({ env = process.env, platform = process.platform, setting = "" } = {}) {
  const home = env.HOME || env.USERPROFILE || homedir();
  const exe = platform === "win32" ? "cdeck.exe" : "cdeck";
  const fromPath = String(env.PATH || "")
    .split(platform === "win32" ? ";" : ":")
    .filter(Boolean)
    .map((dir) => join(dir, exe));
  const homebrew = platform === "win32" ? [] : ["/opt/homebrew/bin/cdeck", "/usr/local/bin/cdeck"];
  return [
    setting.trim(),
    ...fromPath,
    join(cdeckHome(env), "bin", exe),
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

module.exports = { findBinary };
