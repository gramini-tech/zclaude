// What a launch says about the profile it is starting, on the launcher's behalf.

import { info, warn } from "../../ui/log.js";
import { usageError } from "../../errors.js";
import { accountState, boundElsewhere, describeBinding } from "../binding.js";
import { prepareLaunch } from "../launch.js";
import { canonicalConfigDir } from "../paths.js";
import { readIdentity } from "../probe.js";
import { keepShadow, restoreShadow } from "../shadow.js";
import { log } from "../../logger.js";
import { bindAccount, otherAccounts } from "./sign-in.js";

/**
 * Check which account a profile is about to run as, and say so when it is not
 * the one the profile means.
 *
 * A profile's account can change from outside zclaude (`/login` in a
 * session, a plain `claude` in that directory), and a profile running as
 * another account makes its usage row, plan size and every rotation decision
 * describe someone else (owner, 20 Dec 2026: wrong accounts are never linked
 * to profiles; an account that changed gets a new profile). So the shadow of
 * its own login (shadow.js) is put back, and kept current while it matches;
 * with no shadow to put back, the launch is refused.
 *
 * A profile with no binding (signed in outside zclaude, with a plain `claude`
 * in its directory) acquires one here: the first launch is when the profile is
 * being used as that account.
 */
async function reportAccount(record, env) {
  if (record.provider !== "anthropic") return;
  const { state, bound, found } = accountState(record, await readIdentity(record.dir));
  if (state === "matches") {
    await keepShadow(record, { env }).catch((error) => log.warn("profile", "shadow login not kept", { error }));
    return;
  }
  if (state === "drifted") {
    // A /login inside a session lasts only in that session: the profile's own login comes back here.
    const back = await restoreShadow(record, { env });
    if (back.restored) {
      log.warn("profile", "another account's login replaced by the profile's own", {
        name: record.name,
        was: found.accountUuid,
        bound: bound.accountUuid,
      });
      warn(`"${record.name}" was holding ${describeBinding(found)} (a /login inside a session, most likely).`);
      info(`  Put back its own login, ${describeBinding(bound)}. Another account gets a profile of its own.`);
      return;
    }
    // Never run as the wrong account: its usage, plan and rotation would all describe someone else.
    throw usageError(
      `"${record.name}" is for ${describeBinding(bound)}, but its login is now ${describeBinding(found)}, and ${back.why}.`,
      `\`zclaude account login ${record.name}\` signs it back in as the right one; for ${describeBinding(found)}, add a profile of its own: \`zclaude account add <name>\`.`,
    );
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
