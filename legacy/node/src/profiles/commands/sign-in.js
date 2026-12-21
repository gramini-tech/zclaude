// Signing a profile in and out, and undoing a sign-in that landed on the
// wrong account. A profile is one account for its whole life: a sign-in that
// lands on any other is undone, and an account that changed gets a new profile. Anthropic profiles go through Claude Code's own login; a Z.ai
// profile through the Z.ai key flow, injected by the launcher (zaiLogin), so
// this module never reaches back into it.

import { EXIT } from "../../errors.js";
import { log } from "../../logger.js";
import { info, success, warn } from "../../ui/log.js";
import { buildProfileEnv, overridingAuthVars, requireClaude, runClaude } from "../../claude.js";
import { CONSOLE_KEYS_URL } from "../../config.js";
import { bindingFrom, configFileIn } from "../../credentials/identity.js";
import { boundElsewhere, describeBinding, restoreLogin, sameBinding, snapshotLogin } from "../binding.js";
import { claudeCredentialService } from "../keychain-name.js";
import { forgetShadow, keepShadow } from "../shadow.js";
import { forgetCredential, probeProfile, readIdentity } from "../probe.js";
import { isLocalServer, listRegistered, patchRegistered } from "../registry.js";
import { deleteCredential } from "../../store.js";
import { requireProfile } from "./shared.js";

// ------------------------------------------------------------------ sign-in

function authFlags(options) {
  return [
    ...(options.sso ? ["--sso"] : []),
    ...(options.console ? ["--console"] : []),
    ...(options.email ? ["--email", options.email] : []),
  ];
}

/** Every other profile's binding and the login it is holding, for a collision check. */
export async function otherAccounts(name, env) {
  const records = (await listRegistered(env)).filter((other) => other.name !== name && other.provider === "anthropic");
  return Promise.all(
    records.map(async (other) => ({
      name: other.name,
      account: other.account ?? null,
      identity: await readIdentity(other.dir),
    })),
  );
}

/** Record which account this profile is for, from the login it now holds. */
export async function bindAccount(record, binding, env) {
  await patchRegistered(record.name, { account: { ...binding, boundAt: new Date().toISOString() } }, env);
  log.info("profile", "bound to an account", {
    name: record.name,
    accountUuid: binding.accountUuid,
    organizationUuid: binding.organizationUuid,
  });
}

/**
 * Whether the account a sign-in landed on is the one this profile is for.
 *
 * Three ways it is not, and all three end the same way: the sign-in is undone.
 * The binding names a different account; the account is already another
 * profile's; or nothing identifies the account at all, which means the next
 * comparison cannot be made either.
 */
function judgeSignIn({ record, found, taken }) {
  const bound = record.account ?? null;
  if (!found) {
    // A login that names no account cannot be checked now or later, so it is not kept.
    return {
      ok: false,
      why: `${configFileIn(record.dir)} names no account after that sign-in, so it cannot be checked to be "${record.name}"'s`,
      fix: `Run \`zclaude account login ${record.name}\` again.`,
    };
  }
  if (taken) {
    return {
      ok: false,
      why: `${describeBinding(found)} is already "${taken}"`,
      fix: `Two profiles on one account share one quota and report the same usage. Sign in as the other account, or remove "${taken}" first.`,
    };
  }
  if (bound && !sameBinding(bound, found)) {
    return {
      ok: false,
      why: `"${record.name}" is for ${describeBinding(bound)}, and that sign-in landed on ${describeBinding(found)}`,
      fix: `One address can hold two accounts: pick the other organisation on the consent screen. For ${describeBinding(found)}, add a profile of its own: \`zclaude account add <name>\`.`,
    };
  }
  return { ok: true, why: null, fix: null };
}

/**
 * Sign a profile in. Anthropic profiles go through Claude Code's own login
 * with CLAUDE_CONFIG_DIR pointed at the profile, which is what keeps the
 * credential out of the default Keychain item.
 *
 * A profile is an account, so the sign-in is checked against the one it is for
 * and undone when it landed somewhere else. The snapshot comes first: a
 * rollback can only be offered when the login it would restore has actually
 * been read.
 */
export async function signIn(record, { options, env, zaiLogin, interactive }) {
  if (record.provider === "zai") {
    await zaiLogin({ env, options, profile: record.name, interactive });
    return EXIT.OK;
  }
  const bin = requireClaude({ env });
  const childEnv = buildProfileEnv({ baseEnv: env, configDir: record.dir });
  const inherited = overridingAuthVars(childEnv);
  if (inherited.length > 0)
    warn(`${inherited.join(", ")} is set in this shell and overrides an account login. Unset it before signing in.`);
  if (record.account) info(`"${record.name}" is for ${describeBinding(record.account)}.`);
  info(`Signing in to "${record.name}". Claude Code will open your browser.`);
  log.info("profile", "anthropic sign-in", { name: record.name, dir: record.dir });

  const snapshot = await snapshotLogin(record, { env });
  const code = await runClaude(bin, ["auth", "login", ...authFlags(options)], childEnv);
  if (code !== 0) {
    warn(`\`claude auth login\` exited with ${code}. Run \`zclaude account login ${record.name}\` to try again.`);
    return code;
  }

  const probe = await probeProfile(record);
  const found = bindingFrom(probe.identity);
  const taken = boundElsewhere(await otherAccounts(record.name, env), found);
  const verdict = judgeSignIn({ record, found, taken });
  if (!verdict.ok) return await refuseSignIn(record, { snapshot, env, ...verdict });
  if (!sameBinding(record.account ?? null, found)) await bindAccount(record, found, env);
  await keepShadow({ ...record, account: record.account ?? found }, { env }).catch(() => "skipped");
  success(`"${record.name}" is signed in as ${describeBinding(found)}.`);
  return EXIT.OK;
}

/**
 * Undo a sign-in that landed on the wrong account, and say so.
 *
 * Exit code rather than a thrown error: the browser flow succeeded and the
 * message is already the whole story, so a stack-shaped failure on top of it
 * would add nothing.
 */
async function refuseSignIn(record, { snapshot, env, why, fix = null }) {
  const restored = await restoreLogin(record, snapshot, { env });
  warn(`Refused: ${why}.`);
  if (fix) info(`  ${fix}`);
  if (restored) {
    info(
      snapshot.credential || snapshot.identity
        ? `  Nothing was changed; "${record.name}" still holds the login it had.`
        : `  Nothing was changed; "${record.name}" is signed out, as it was.`,
    );
  } else {
    // Never left holding the wrong account: signed out instead, which a sign-in fixes.
    await forgetCredential(record.dir, { env }).catch(() => false);
    warn(
      `  The previous login could not be put back, so "${record.name}" is signed out rather than left on the wrong account. Run \`zclaude account login ${record.name}\` to sign it in again.`,
    );
  }
  log.warn("profile", "sign-in refused", { name: record.name, why, restored });
  return EXIT.AUTH;
}

// ----------------------------------------------------------- login / logout

export async function cmdLoginProfile(context) {
  const record = await requireProfile(context.args[0], context.env, "be signed in to; it has no login");
  return signIn(record, context);
}

/**
 * Sign one profile in, by name, from outside this module.
 *
 * The launch picker needs it: a row reading "login expired" should be fixable
 * where you are looking at it, rather than by quitting and remembering a
 * subcommand.
 * @param {string} name
 * @param {{env: NodeJS.ProcessEnv, zaiLogin: Function, interactive: boolean}} context
 */
export async function signInProfile(name, { env, zaiLogin, interactive }) {
  const record = await requireProfile(name, env, "be signed in to; it has no login");
  return signIn(record, { options: {}, env, zaiLogin, interactive });
}

export async function cmdLogoutProfile({ args, env }) {
  const record = await requireProfile(args[0], env, "be signed out; it has no login");
  if (record.provider === "zai") {
    const { removed } = await deleteCredential({ env, profile: record.name });
    if (removed.length === 0) info(`"${record.name}" had no stored Z.ai key.`);
    else success(`Removed the Z.ai key for "${record.name}" from: ${removed.join(", ")}.`);
    info(`The key still exists on your Z.ai account. Revoke it at ${CONSOLE_KEYS_URL} if you no longer need it.`);
    return EXIT.OK;
  }
  const bin = requireClaude({ env });
  const code = await runClaude(bin, ["auth", "logout"], buildProfileEnv({ baseEnv: env, configDir: record.dir }));
  // Signed out on purpose: nothing is to be put back.
  if (code === 0) await forgetShadow(record, { env });
  if (code === 0) success(`"${record.name}" is signed out. Your other profiles and your default login are untouched.`);
  return code;
}

/**
 * Forget every profile's credentials, for `self-uninstall`. The profile
 * directories go with ~/.zclaude; the credential items live outside it, so
 * they have to be removed by name or they linger in the Keychain forever.
 * @param {NodeJS.ProcessEnv} [env]
 * @param {{platform?: NodeJS.Platform, security?: import("../../credentials/keychain.js").SecurityRunner}} [options]
 *   security: the Keychain to use, for a test; ZCLAUDE_NO_KEYCHAIN still keeps it off
 */
export async function forgetAllProfiles(env = process.env, { platform = process.platform, security } = {}) {
  const records = await listRegistered(env);
  const forgotten = [];
  for (const record of records) {
    if (isLocalServer(record)) continue;
    if (record.provider === "zai") {
      const { removed } = await deleteCredential({
        env,
        platform,
        profile: record.name,
        ...(security && { security }),
      });
      if (removed.length > 0) forgotten.push(`${record.name} (Z.ai key)`);
    } else if (await forgetCredential(record.dir, { platform, env, ...(security && { security }) })) {
      forgotten.push(`${record.name} (${claudeCredentialService(record.dir)})`);
    }
  }
  return { profiles: records.map((record) => record.name), forgotten };
}
