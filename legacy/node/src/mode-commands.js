// `zclaude mode`: the permission mode every session zclaude starts runs in.
// claude leaves it to Claude Code; auto is auto mode; edits is Accept edits;
// bypass is Claude Code's bypass-permissions mode (no prompts and no checks,
// for any model). Kept in ~/.zclaude/settings only, never a project's file.

import { EXIT, usageError } from "./errors.js";
import { info, success } from "./ui/log.js";
import { nextPermissionMode, PERMISSION_MODES, permissionMode, setPermissionMode } from "./settings.js";

function printJson(value) {
  process.stdout.write(`${JSON.stringify(value, undefined, 2)}\n`);
  return EXIT.OK;
}

/** What each mode means, in a line. */
const MODE_TEXT = Object.freeze({
  claude: "left to Claude Code's own settings",
  auto: "auto mode: actions are checked, and the risky ones are refused",
  edits: "Accept edits: file edits run without asking, everything else asks",
  bypass: "bypass permissions: nothing asks and nothing is checked, for any model",
});

/**
 * `zclaude mode [claude|auto|edits|bypass|next]`: show the mode, set it, or
 * move to the next one (what the editor's button does).
 * @param {{options: {args?: string[], json?: boolean}, env: NodeJS.ProcessEnv}} context
 */
export async function cmdMode({ options, env }) {
  const [wanted, ...extra] = options.args ?? [];
  if (extra.length > 0)
    throw usageError("`zclaude mode` takes one mode.", `One of: ${PERMISSION_MODES.join(", ")}, next.`);
  const current = await permissionMode(env);
  if (wanted !== undefined && wanted !== "next" && !PERMISSION_MODES.includes(wanted)) {
    throw usageError(`"${wanted}" is not a mode.`, `One of: ${PERMISSION_MODES.join(", ")}, next.`);
  }
  const mode =
    wanted === undefined
      ? current
      : await setPermissionMode(wanted === "next" ? nextPermissionMode(current) : wanted, env);
  if (options.json)
    return printJson({ mode, text: MODE_TEXT[mode], modes: PERMISSION_MODES, next: nextPermissionMode(mode) });
  const say = wanted === undefined ? info : success;
  say(`Permission mode: ${mode} (${MODE_TEXT[mode]}).`);
  if (wanted !== undefined && mode !== current) {
    info("  New sessions start in it; editor sessions move at their next turn. Open terminal sessions keep theirs.");
  }
  if (wanted === undefined)
    info(`  \`zclaude mode <${PERMISSION_MODES.join("|")}>\` sets it; \`zclaude mode next\` cycles.`);
  return EXIT.OK;
}
