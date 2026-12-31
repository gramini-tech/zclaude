// What a session's page asks the editor to open: a file at its line, and a change in the editor's own diff.
// The two sides of a change are versions that the session kept (its piles), read from the daemon, so a
// change of long ago or on another machine opens as well. The right side is the file itself where
// it still is as the session left it.

"use strict";

const { homedir } = require("node:os");
const { basename, isAbsolute, resolve } = require("node:path");
const vscode = require("vscode");
const { state, tell } = require("./host.js");

/** The scheme of a version that a session kept; which one is in the query. */
const KEPT = "cdeck-kept";

/** Where the daemon has a version: on this machine, or through it on `at`. */
function pilePath({ at, session, pile }) {
  const there = at ? `at/${encodeURIComponent(at)}/` : "";
  return `${there}sessions/${encodeURIComponent(session)}/piles/${encodeURIComponent(pile)}`;
}

/** The text of one side; a file that was made or deleted has none there. */
const textOf = (kept) => (kept.pile ? state.daemon.text(pilePath(kept)) : Promise.resolve(""));

/** Gives the editor the text behind an address that `keptUri` made. */
const keptFiles = { provideTextDocumentContent: (uri) => textOf(JSON.parse(uri.query)) };

/** The address of a version. The path is only for its name and its language. */
const keptUri = (path, kept) =>
  vscode.Uri.from({ scheme: KEPT, path: `/${path.replaceAll("\\", "/").replace(/^\/+/u, "")}`, query: JSON.stringify(kept) });

/** A path as the session wrote it, on this disk. */
function onDisk(path, cwd) {
  if (/^~[\\/]/u.test(path)) return resolve(homedir(), path.slice(2));
  return isAbsolute(path) ? path : resolve(cwd, path);
}

/** Whether something is at `uri`. */
async function isThere(uri) {
  try {
    await vscode.workspace.fs.stat(uri);
    return true;
  } catch {
    // Whatever keeps it from being read, there is nothing to open.
    return false;
  }
}

/**
 * Open a file that the page named, at its line, in `column`.
 * @param {{path: string, line: number | null, cwd: string}} place
 * @param {number} column
 */
async function openFile({ path, line, cwd }, column) {
  const uri = vscode.Uri.file(onDisk(String(path), String(cwd)));
  if (!(await isThere(uri))) {
    tell(`There is no ${path} here.`);
    return;
  }
  const at = new vscode.Position(Math.max(0, (Number(line) || 1) - 1), 0);
  const options = { viewColumn: column, preview: true, ...(line ? { selection: new vscode.Range(at, at) } : {}) };
  await vscode.commands.executeCommand("vscode.open", uri, options);
}

/**
 * The file itself, if it is on this machine and holds `text`.
 * @param {{at?: string, path: string, cwd?: string}} change
 * @param {string} text
 */
async function sameOnDisk({ at, path, cwd }, text) {
  if (at || !cwd) return null;
  const uri = vscode.Uri.file(onDisk(path, cwd));
  try {
    const now = Buffer.from(await vscode.workspace.fs.readFile(uri)).toString("utf8");
    return now === text ? uri : null;
  } catch {
    // Gone or not to be read: the kept version is shown.
    return null;
  }
}

/**
 * Open a change of a session as a diff, in `column`.
 * @param {{at?: string, session: string, cwd?: string, path: string, before: string | null, after: string | null}} change
 * @param {number} column
 */
async function openDiff({ before, after, ...change }, column) {
  const { at, session, path } = change;
  const side = (pile) => ({ at, session, pile });
  try {
    const text = await textOf(side(after));
    const right = (after && (await sameOnDisk(change, text))) || keptUri(path, side(after));
    const title = `${basename(path)}: what the session changed`;
    const options = { viewColumn: column, preview: true };
    await vscode.commands.executeCommand("vscode.diff", keptUri(path, side(before)), right, title, options);
  } catch (error) {
    tell(`Could not open the change of ${path}: ${error.message}`, "error");
  }
}

module.exports = { KEPT, keptFiles, openDiff, openFile };
