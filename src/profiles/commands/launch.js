// What a launch says about the profile it is starting, on the launcher's behalf.

import { info, warn } from "../../ui/log.js";
import { accountState, boundElsewhere, describeBinding } from "../binding.js";
import { prepareLaunch } from "../launch.js";
import { canonicalConfigDir } from "../paths.js";
import { readIdentity } from "../probe.js";
import { bindAccount, otherAccounts } from "./sign-in.js";

/**
 * Check which account a profile is about to run as, and say so when it is not
 * the one the profile means.
 *
 * Warned rather than refused. A profile's account can change from outside
 * zclaude (`/logout` in a session, a plain `claude` in that directory), and
 * refusing to start would leave somebody mid-task with no way to run anything
 * while they sorted it out. What is at stake is the reporting, not the session:
 * the usage row, the plan size and every rotation decision would describe the
 * wrong account.
 *
 * A profile with no binding (signed in outside zclaude, with a plain `claude`
 * in its directory) acquires one here: the first launch is when the profile is
 * being used as that account.
 */
async function reportAccount(record, env) {
  if (record.provider !== "anthropic") return;
  const { state, bound, found } = accountState(record, await readIdentity(record.dir));
  if (state === "drifted") {
    warn(`"${record.name}" is for ${describeBinding(bound)}, but its login is now ${describeBinding(found)}.`);
    info(`  Usage and rotation for "${record.name}" describe the wrong account.`);
    info(`  \`zclaude account login ${record.name}\` to sign back in as the right one,`);
    info(`  \`zclaude account rebind ${record.name}\` to accept the change.`);
    return;
  }
  if (state !== "unbound" || !found) return;
  const taken = boundElsewhere(await otherAccounts(record.name, env), found);
  if (taken) {
    warn(`"${record.name}" and "${taken}" are signed in to the same account, so they share one quota.`);
    info(`  \`zclaude account login ${record.name}\` and pick the other organisation, or remove one of them.`);
    return;
  }
  await bindAccount(record, found, env);
}

/** Resolve a profile's launch environment. Used by the launcher. */
export async function launchContext(record, env, { inject = null } = {}) {
  const prepared = await prepareLaunch(record, env, { inject });
  reportPreparation(prepared, record);
  await reportAccount(record, env);
  return { ...prepared, dir: canonicalConfigDir(record.dir) };
}

/** Tell the user what a launch had to work around. */
export function reportPreparation(prepared, record) {
  if (prepared.recreated)
    warn(
      `${record.name}: its directory was missing and has been recreated. Claude Code keys credentials by that path, so an earlier login for it may still apply; run \`zclaude account login ${record.name}\` if it is signed out.`,
    );
  if (prepared.occupied.length > 0)
    warn(
      `${record.name}: ${prepared.occupied.join(", ")} exist inside the profile as real files, so they are not shared.`,
    );
  if (prepared.adopted.length > 0)
    info(`${record.name}: now shares ${prepared.adopted.join(", ")}; what the profile had there was merged in.`);
  for (const kept of prepared.kept)
    warn(`${record.name}: files that differ from the shared copy were kept at ${kept}.`);
  if (prepared.detached.length > 0)
    warn(`${record.name}: ${prepared.detached.join(", ")} stopped being shared. Run \`zclaude account check\`.`);
  if (prepared.folded.length > 0)
    info(`${record.name}: settings changed in this profile now apply everywhere (${prepared.folded.join(", ")}).`);
  if (prepared.settingsError) warn(`${record.name}: ${prepared.settingsError}`);
}
