// Adding, removing and renaming a profile.
//
// Adding one creates the directory and signs it in; a sign-in that does not
// finish takes the new profile away again, so a half-made profile never
// lingers.

import { EXIT, InterruptedError, ZclaudeError, usageError } from "../../errors.js";
import { log } from "../../logger.js";
import { info, success, warn } from "../../ui/log.js";
import { askCopyMcp, askProfileName, askProvider, askSharing, askWhichToRemove } from "../../ui/profile-wizard.js";
import { confirmChoice } from "../../ui/wizard.js";
import { CONSOLE_KEYS_URL } from "../../config.js";
import { claudeCredentialService } from "../keychain-name.js";
import { createProfile, defaultConfigDir, deleteProfile } from "../launch.js";
import { validateProfileName } from "../paths.js";
import { forgetCredential } from "../probe.js";
import { forgetShadow } from "../shadow.js";
import { isLocalServer, listRegistered, renameRegistered } from "../registry.js";
import { mcpServersWithSecrets, readDefaultConfig, trustedProjects } from "../seed.js";
import { loadRouterConfig } from "../../router/config.js";
import { deleteCredential, readState, writeState } from "../../store.js";
import { allSessions } from "../../sessions/index.js";
import { dirname } from "node:path";
import { signIn } from "./sign-in.js";
import { profileSummaries } from "./list.js";
import { addLocalProfile } from "./local.js";
import { describeShare, parseProvider, parseShare, providerLabel, requireProfile } from "./shared.js";

// ---------------------------------------------------------------------- add

/** A name as it will be stored, or a usage error saying why it cannot be. */
function nameChecker(taken) {
  return (raw) => validateProfileName(raw, { taken });
}

/**
 * Create a profile and sign it in. Returns the profile's name, or throws when
 * the sign-in did not finish, in which case the profile is gone again.
 *
 * Asks only what it must: a name, a provider, and what to share. Trusted
 * folders come along whenever settings are shared, and MCP servers are asked
 * about only when there are some, naming the ones that carry secrets.
 */
async function addProfile({ args, options, env, interactive, zaiLogin }) {
  const [given] = args;
  if (!interactive && (!given || !options.provider)) {
    throw usageError(
      "Adding a profile without a terminal needs both a name and a provider.",
      "Example: zclaude account add work --provider anthropic --no-login",
    );
  }
  const taken = (await listRegistered(env)).map((profile) => profile.name);
  const check = nameChecker(taken);
  const name = given ? check(given) : await askProfileName(check);
  const provider = parseProvider(options.provider) ?? (await askProvider());
  if (provider === "vllm") return addLocalProfile({ name, options, env, interactive });
  const share = parseShare(options.share) ?? (interactive ? await askSharing() : { config: true, history: true });

  const source = await readDefaultConfig(defaultConfigDir(env));
  const servers = Object.keys(source?.mcpServers ?? {});
  const mcp =
    interactive && servers.length > 0 ? await askCopyMcp(servers, mcpServersWithSecrets(source?.mcpServers)) : false;
  const trust = share.config && trustedProjects(source).length > 0;

  const { record } = await createProfile({ name, provider, share, mcp, trust, env });
  success(`Created "${record.name}" (${providerLabel(record.provider)}), sharing ${describeShare(record.share)}.`);
  log.info("profile", "added", { name: record.name, dir: record.dir });

  // Without a terminal an Anthropic sign-in has no browser to come back to.
  const zaiKeyGiven = provider === "zai" && Boolean(env.ZAI_API_KEY?.trim());
  if (options.noLogin || (!interactive && !zaiKeyGiven)) {
    info(`Sign it in with \`zclaude account login ${record.name}\`, or just run \`zclaude ${record.name}\`.`);
    return record.name;
  }
  await firstSignIn(record, { options, env, zaiLogin, interactive });
  return record.name;
}

/** Sign a new profile in, or take it away again when that does not finish. */
async function firstSignIn(record, context) {
  let code;
  try {
    code = await signIn(record, context);
  } catch (error) {
    await undoAdd(record, context.env);
    throw error;
  }
  if (code === EXIT.OK) return;
  await undoAdd(record, context.env);
  throw new ZclaudeError(`"${record.name}" was not added, because its sign-in did not finish.`, {
    exitCode: code,
    hint: `Run \`zclaude account add ${record.name}\` to try again, or add --no-login to sign in later.`,
  });
}

/** Take a profile whose first sign-in failed away again, login and all. */
async function undoAdd(record, env) {
  if (record.provider === "zai") await deleteCredential({ env, profile: record.name }).catch(() => {});
  else await forgetCredential(record.dir).catch(() => false);
  await deleteProfile(record, env).catch((error) =>
    warn(`Could not remove the unfinished "${record.name}": ${error.message}`),
  );
  info(`Removed the unfinished profile "${record.name}".`);
}

export async function cmdAdd(context) {
  await addProfile(context);
  return EXIT.OK;
}

/**
 * The add flow for the launch menu: asks for everything, signs in, and answers
 * with the new profile's name so the launch can carry on into it.
 * @param {{env: NodeJS.ProcessEnv, zaiLogin: Function}} context
 */
export function addProfileInteractively({ env, zaiLogin }) {
  return addProfile({ args: [], options: {}, env, interactive: true, zaiLogin });
}

/** Sessions running on a profile right now, started by zclaude or not. */
async function sessionsOn(name, env) {
  const sessions = await allSessions({ env, reap: false }).catch(() => []);
  return sessions.filter((session) => session.profile === name);
}

/** Asked before a profile goes: what it takes with it, defaulting to no. */
async function confirmRemoval(record, { interactive, options }) {
  if (options.yes) return;
  if (!interactive)
    throw usageError(
      "Removing a profile without a terminal needs --yes.",
      `Example: zclaude account remove ${record.name} --yes`,
    );
  const what =
    record.provider === "zai"
      ? "its stored Z.ai key, settings and transcripts"
      : "its login, settings and transcripts kept in the profile";
  const question = isLocalServer(record)
    ? `Remove "${record.name}"? The router stops sending work to ${record.url}; the server itself is not touched.`
    : `Remove "${record.name}"? This deletes ${what} (${dirname(record.dir)}). Anything it shares with ~/.claude stays.`;
  const choice = await confirmChoice(
    question,
    [
      { name: "No, keep it", value: "keep" },
      { name: `Yes, remove "${record.name}"`, value: "remove" },
    ],
    "keep",
  );
  if (choice !== "remove") throw new InterruptedError("Nothing was removed.");
}

/**
 * Remove a profile: its login, its directory and its registry entry. Shared
 * items are symlinks into ~/.claude, so removing the directory never reaches
 * them. A profile with a session running is refused without --force: deleting
 * the directory under a live Claude Code would leave it writing into nothing.
 */
export async function cmdRemove({ args, options, env, interactive, platform = process.platform }) {
  let [name] = args;
  if (!name) {
    const records = await listRegistered(env);
    if (records.length === 0) {
      info("There are no profiles to remove.");
      return EXIT.OK;
    }
    if (!interactive) throw usageError("Which profile?", "Example: zclaude account remove work --yes");
    const summaries = await profileSummaries(env);
    name = await askWhichToRemove(
      summaries.map((row) => ({ name: row.name, description: `${row.provider} · ${row.account}` })),
    );
  }
  const record = await requireProfile(name, env);
  const running = await sessionsOn(record.name, env);
  if (running.length > 0 && !options.force) {
    throw usageError(
      `"${record.name}" has ${running.length} session${running.length === 1 ? "" : "s"} running (pid ${running.map((one) => one.pid).join(", ")}).`,
      `Quit ${running.length === 1 ? "it" : "them"} first, or pass --force to remove it anyway.`,
    );
  }
  await confirmRemoval(record, { interactive, options });
  if (record.provider === "zai") {
    const { removed } = await deleteCredential({ env, profile: record.name });
    if (removed.length > 0) info(`Removed the Z.ai key from: ${removed.join(", ")}.`);
    info(`The key still exists on your Z.ai account; revoke it at ${CONSOLE_KEYS_URL} if you no longer need it.`);
  } else if (record.dir) {
    await forgetShadow(record, { env, platform });
    if (await forgetCredential(record.dir, { platform }))
      info(`Removed the Claude Code login (${claudeCredentialService(record.dir)}).`);
  }
  const { root } = await deleteProfile(record, env);
  success(root ? `Removed "${record.name}" and ${root}.` : `Removed "${record.name}".`);
  return EXIT.OK;
}

// ------------------------------------------------------------------- rename

/**
 * Rename a profile. Its directory keeps the path it was created with, because
 * Claude Code names the profile's Keychain item after that path: moving it
 * would sign the profile out.
 */
export async function cmdRename({ args, env }) {
  const [from, to] = args;
  if (!from || !to)
    throw usageError("Rename needs the current name and the new one.", "Example: zclaude account rename work acme");
  const record = await requireProfile(from, env);
  const taken = (await listRegistered(env)).map((profile) => profile.name).filter((one) => one !== record.name);
  const name = validateProfileName(to, { taken });
  if (name === record.name) {
    info(`"${record.name}" already has that name.`);
    return EXIT.OK;
  }
  await renameRegistered(record.name, name, env);
  const state = await readState(env).catch(() => ({}));
  if (state.lastProfile === record.name) await writeState({ lastProfile: name }, env).catch(() => {});
  success(
    isLocalServer(record)
      ? `"${record.name}" is now "${name}".`
      : `"${record.name}" is now "${name}". Its login and directory are unchanged.`,
  );
  const routes = await routesNaming(record.name, env);
  if (routes.length > 0) {
    warn(
      `The router's ${routes.join(", ")} still name "${record.name}". Point them at "${name}" with \`zclaude router route\`.`,
    );
  }
  return EXIT.OK;
}

/** Router targets that name a profile, so a rename can say which went stale. */
async function routesNaming(name, env) {
  const { config } = await loadRouterConfig({ env }).catch(() => ({ config: { targets: {} } }));
  return Object.entries(config.targets ?? {})
    .filter(([, target]) => target.profile === name || target.zaiProfile === name)
    .map(([target]) => `target "${target}"`);
}
