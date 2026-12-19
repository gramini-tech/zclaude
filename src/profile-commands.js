// `zclaude account <sub>`: the accounts zclaude knows (command-groups.js
// dispatches here).
//
// The entry point of the group and nothing else: which word reaches which
// handler, and the few functions the launcher and the other groups call. The
// handlers live with their subjects under profiles/commands/:
//
//   list.js     `list`, `show`, and the summary lines other surfaces reuse
//   sign-in.js  `login`, `logout`, `rebind`
//   manage.js   `add`, `remove`, `rename`
//   doctor.js   `check`
//   shell.js    `shell`, `env`
//   local.js    the same commands for a local model server
//   launch.js   what a launch says about the profile it starts
//   shared.js   the vocabulary they share

import { usageError } from "./errors.js";
import { cmdDoctor } from "./profiles/commands/doctor.js";
import { cmdList, cmdShow } from "./profiles/commands/list.js";
import { cmdAdd, cmdRemove, cmdRename } from "./profiles/commands/manage.js";
import { cmdShell, cmdEnv } from "./profiles/commands/shell.js";
import { cmdLoginProfile, cmdLogoutProfile, cmdRebind } from "./profiles/commands/sign-in.js";

// What the launcher, the other command groups and the tests reach this group by.
export { addProfileInteractively } from "./profiles/commands/manage.js";
export { launchContext } from "./profiles/commands/launch.js";
export { profileSummaries } from "./profiles/commands/list.js";
export { forgetAllProfiles, signInProfile } from "./profiles/commands/sign-in.js";
export { describeShare } from "./profiles/commands/shared.js";

const SUBCOMMANDS = Object.freeze({
  add: cmdAdd,
  list: cmdList,
  show: cmdShow,
  login: cmdLoginProfile,
  logout: cmdLogoutProfile,
  remove: cmdRemove,
  rename: cmdRename,
  shell: cmdShell,
  env: cmdEnv,
  doctor: cmdDoctor,
  rebind: cmdRebind,
});

const PROFILE_SUBCOMMANDS = Object.freeze(Object.keys(SUBCOMMANDS));

/**
 * @param {{options: object, env: NodeJS.ProcessEnv, args?: string[]}} context
 * @param {{zaiLogin: Function, interactive: boolean}} deps
 */
export function cmdProfile(context, { zaiLogin, interactive }) {
  const [sub, ...rest] = context.options.args ?? [];
  if (!sub) throw usageError("`zclaude account` needs a subcommand.", `One of: ${PROFILE_SUBCOMMANDS.join(", ")}.`);
  const handler = SUBCOMMANDS[sub];
  if (!handler)
    throw usageError(`\`zclaude account ${sub}\` is not a command.`, `One of: ${PROFILE_SUBCOMMANDS.join(", ")}.`);
  return handler({ ...context, args: rest, interactive, zaiLogin });
}
