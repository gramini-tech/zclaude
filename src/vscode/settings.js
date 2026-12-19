// The one editor setting zclaude writes: Claude Code's process wrapper.
//
// Claude Code's extension starts every session through
// `claudeCode.claudeProcessWrapper` when it is set, and it reads the setting
// afresh for each session it starts (its settings cache is dropped on every
// configuration change). So writing it into each editor's user settings makes
// the editor follow `zclaude use` from the next session on, in every window,
// with no reload and no extension update. The file is JSONC and people keep
// comments in it, so it is edited in place with VS Code's own parser, never
// re-serialised, and nothing else in it is touched.

import { existsSync } from "node:fs";
import { readFile, rename, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

import { applyEdits, modify, parse } from "jsonc-parser";

import { EDITORS } from "./index.js";

export const WRAPPER_SETTING = "claudeCode.claudeProcessWrapper";
const WRAPPER_NAME = "claude-vscode-wrapper";

/** An editor's user settings file, where its machine-scoped settings live. */
export function userSettingsPath(editor, { env = process.env, platform = process.platform } = {}) {
  const home = env.HOME || env.USERPROFILE || homedir();
  if (platform === "darwin")
    return join(home, "Library", "Application Support", editor.dataDir, "User", "settings.json");
  if (platform === "win32")
    return join(env.APPDATA || join(home, "AppData", "Roaming"), editor.dataDir, "User", "settings.json");
  return join(env.XDG_CONFIG_HOME || join(home, ".config"), editor.dataDir, "User", "settings.json");
}

/** Whether a wrapper path is zclaude's, and so ours to replace or remove. */
export function isOurWrapper(value) {
  return typeof value === "string" && value.endsWith(`/${WRAPPER_NAME}`);
}

/** The indentation a file already uses, so an inserted line matches it. */
function indentOf(text) {
  const line = /^([\t ]+)"/mu.exec(text);
  if (!line) return { insertSpaces: true, tabSize: 4 };
  return line[1].includes("\t") ? { insertSpaces: false, tabSize: 1 } : { insertSpaces: true, tabSize: line[1].length };
}

/**
 * The settings text with the wrapper set to `wrapper`, or removed with null.
 * A wrapper somebody else set is theirs: the text comes back unchanged and the
 * outcome says so.
 * @returns {{text: string, outcome: "set" | "unchanged" | "removed" | "foreign"}}
 */
export function withWrapper(text, wrapper) {
  const source = text.trim() ? text : "{}\n";
  const current = parse(source, [], { allowTrailingComma: true })?.[WRAPPER_SETTING];
  if (current && !isOurWrapper(current)) return { text, outcome: "foreign" };
  if (current === (wrapper ?? undefined)) return { text, outcome: "unchanged" };
  const edits = modify(source, [WRAPPER_SETTING], wrapper ?? undefined, { formattingOptions: indentOf(source) });
  return { text: applyEdits(source, edits), outcome: wrapper ? "set" : "removed" };
}

/**
 * Point every installed editor at the wrapper, or take it away with null. An
 * editor is installed when its user settings directory exists; a settings file
 * that does not yet exist there is created.
 * @returns {Promise<Array<{label: string, path: string, outcome: string}>>}
 */
export async function pointEditorsAt(wrapper, { env = process.env, platform = process.platform } = {}) {
  const results = [];
  for (const editor of EDITORS) {
    const path = userSettingsPath(editor, { env, platform });
    if (!existsSync(dirname(path))) continue;
    const before = await readFile(path, "utf8").catch(() => "");
    const { text, outcome } = withWrapper(before, wrapper);
    if (text !== before && (outcome === "set" || outcome === "removed")) {
      const tmp = `${path}.zclaude-${process.pid}.tmp`;
      await writeFile(tmp, text, { mode: 0o644 });
      await rename(tmp, path);
    }
    results.push({ label: editor.label, path, outcome });
  }
  return results;
}
