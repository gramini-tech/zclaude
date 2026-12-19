// `zclaude account <sub>`: the accounts zclaude knows (command-groups.js
// dispatches here).
//
// A profile is a config directory with its own login. Adding one creates the
// directory and signs it in; a sign-in that does not finish takes the new
// profile away again, so a half-made profile never lingers. The Z.ai sign-in
// is injected rather than imported, so this module never reaches back into the
// launcher.

import { spawn } from "node:child_process";
import { stat } from "node:fs/promises";
import { dirname } from "node:path";

import { buildProfileEnv, overridingAuthVars, requireClaude, runClaude } from "./claude.js";
import { MANAGED_SETTINGS_PATHS } from "./claude-settings.js";
import { CONSOLE_KEYS_URL } from "./config.js";
import { EXIT, InterruptedError, usageError, ZclaudeError } from "./errors.js";
import { log } from "./logger.js";
import {
  accountState,
  bindingFrom,
  boundElsewhere,
  describeBinding,
  restoreLogin,
  sameBinding,
  snapshotLogin,
} from "./profiles/binding.js";
import { claudeCredentialService, credentialFilePath, DEFAULT_CREDENTIAL_SERVICE } from "./profiles/keychain-name.js";
import { createProfile, defaultConfigDir, defaultLoginDir, deleteProfile, prepareLaunch } from "./profiles/launch.js";
import { canonicalConfigDir, CLAUDE_COMMANDS, validateProfileName } from "./profiles/paths.js";
import { accountLabel, authStatus, forgetCredential, probeProfile, readIdentity } from "./profiles/probe.js";
import {
  getRegistered,
  isLocalServer,
  listRegistered,
  patchRegistered,
  PROVIDERS,
  putRegistered,
  renameRegistered,
} from "./profiles/registry.js";
import {
  DEFAULT_EQUIVALENT,
  chooseModel,
  describeModel,
  describeNetwork,
  inspectModel,
  listServerModels,
  locateServer,
  notPrimary,
  parseEquivalent,
  serverUrl,
} from "./profiles/local.js";
import { mcpServersWithSecrets, readDefaultConfig, trustedProjects } from "./profiles/seed.js";
import { detachedShares } from "./profiles/share.js";
import { loadRouterConfig } from "./router/config.js";
import { deleteCredential, loadCredential, readState, writeState } from "./store.js";
import {
  defaultLoginRecord,
  formatCredits,
  formatUsage,
  signInHint,
  usageForAll,
  usageKeyOf,
  usageRows,
} from "./usage/index.js";
import {
  accountKey,
  configFileIn,
  configFilePath,
  describeIdentity,
  readIdentityBlock,
  sameAccountGroups,
} from "./credentials/identity.js";
import { credentialExists } from "./credentials/keychain.js";
import { allSessions } from "./sessions/index.js";
import { info, mask, paint, success, warn } from "./ui/log.js";
import {
  askCopyMcp,
  askProfileName,
  askProvider,
  askEquivalent,
  askServedModel,
  askServerUrl,
  askSharing,
  askWhichToRemove,
} from "./ui/profile-wizard.js";
import { confirmChoice } from "./ui/wizard.js";

const SHARE_CHOICES = Object.freeze({
  all: { config: true, history: true },
  both: { config: true, history: true },
  config: { config: true, history: false },
  history: { config: false, history: true },
  none: { config: false, history: false },
});

/** `--share all|config|history|none` as a pair of booleans. */
export function parseShare(value) {
  if (value === undefined) return null;
  const key = String(value).trim().toLowerCase();
  if (!Object.hasOwn(SHARE_CHOICES, key)) {
    throw usageError(`--share does not accept "${value}".`, "Use all, config, history or none.");
  }
  return { ...SHARE_CHOICES[key] };
}

/** @returns {"anthropic" | "zai" | null} */
/** @returns {"anthropic" | "zai" | "vllm" | null} */
function parseProvider(value) {
  if (value === undefined) return null;
  const key = String(value).trim().toLowerCase();
  if (!PROVIDERS.includes(key)) {
    throw usageError(`--provider does not accept "${value}".`, `Use ${PROVIDERS.join(", ")}.`);
  }
  return /** @type {"anthropic" | "zai" | "vllm"} */ (key);
}

export function describeShare(share) {
  const parts = [share?.config ? "config" : null, share?.history ? "history" : null].filter(Boolean);
  return parts.length > 0 ? parts.join(" + ") : "nothing";
}

function providerLabel(provider) {
  if (provider === "vllm") return "local model server";
  return provider === "zai" ? "Z.ai GLM Coding Plan" : "Anthropic account";
}

/**
 * The profile a command names. `what` is passed by the commands that only make
 * sense for an account (sign-in, a pinned shell): a local model server has no
 * login and no config directory, and is refused with what it is instead.
 */
async function requireProfile(name, env, what = null) {
  if (!name) throw usageError("Which profile?", "Run `zclaude account list` to see the names.");
  const record = await getRegistered(name, env);
  if (record && what && isLocalServer(record)) throw notPrimary(record.name, what, record.equivalent);
  if (record) return record;
  const known = (await listRegistered(env)).map((profile) => profile.name);
  throw usageError(
    `There is no profile named "${name}".`,
    known.length > 0 ? `Known profiles: ${known.join(", ")}.` : "Create one with `zclaude account add`.",
  );
}

// ------------------------------------------------------------------ sign-in

function authFlags(options) {
  return [
    ...(options.sso ? ["--sso"] : []),
    ...(options.console ? ["--console"] : []),
    ...(options.email ? ["--email", options.email] : []),
  ];
}

/** Every other profile's binding and the login it is holding, for a collision check. */
async function otherAccounts(name, env) {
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
async function bindAccount(record, binding, env) {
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
function judgeSignIn({ record, found, taken, rebind }) {
  const bound = record.account ?? null;
  if (!found) {
    // Nothing identifies the account, so nothing can be said about whether it
    // is the right one. Refusing here would be a dead end over a file the
    // person cannot edit, so the login stands and the profile stays unbound.
    return {
      ok: true,
      why: null,
      fix: null,
      warning: `${configFileIn(record.dir)} names no account, so "${record.name}" cannot be tied to one. Its usage row may describe a different plan than its name does.`,
    };
  }
  if (taken) {
    return {
      ok: false,
      why: `${describeBinding(found)} is already "${taken}"`,
      fix: `Two profiles on one account share one quota and report the same usage. Sign in as the other account, or remove "${taken}" first.`,
      warning: null,
    };
  }
  if (bound && !rebind && !sameBinding(bound, found)) {
    return {
      ok: false,
      why: `"${record.name}" is for ${describeBinding(bound)}, and that sign-in landed on ${describeBinding(found)}`,
      fix: `One address can hold two accounts. Pick the other organisation on the consent screen, or run \`zclaude account login ${record.name} --rebind\` to move "${record.name}" to this account.`,
      warning: null,
    };
  }
  return { ok: true, why: null, fix: null, warning: null };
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
async function signIn(record, { options, env, zaiLogin, interactive }) {
  if (record.provider === "zai") {
    await zaiLogin({ env, options, profile: record.name, interactive });
    return EXIT.OK;
  }
  const bin = requireClaude({ env });
  const childEnv = buildProfileEnv({ baseEnv: env, configDir: record.dir });
  const inherited = overridingAuthVars(childEnv);
  if (inherited.length > 0)
    warn(`${inherited.join(", ")} is set in this shell and overrides an account login. Unset it before signing in.`);
  if (record.account && !options.rebind) info(`"${record.name}" is for ${describeBinding(record.account)}.`);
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
  const verdict = judgeSignIn({ record, found, taken, rebind: Boolean(options.rebind) });
  if (!verdict.ok) return await refuseSignIn(record, { snapshot, env, ...verdict });

  if (verdict.warning) {
    warn(verdict.warning);
    success(`"${record.name}" is signed in${probe.identity?.email ? ` as ${probe.identity.email}` : ""}.`);
    return EXIT.OK;
  }
  if (!sameBinding(record.account ?? null, found)) await bindAccount(record, found, env);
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
    warn(
      `  The previous login could not be put back, so "${record.name}" now holds that account. Run \`zclaude account login ${record.name}\` again, or \`zclaude account rebind ${record.name}\` to accept it.`,
    );
  }
  log.warn("profile", "sign-in refused", { name: record.name, why, restored });
  return EXIT.AUTH;
}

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

async function cmdAdd(context) {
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

// --------------------------------------------------------------------- list

/**
 * Every profile with what its directory says about its login. A Z.ai profile
 * is a key, not an account: an Anthropic login its directory happens to hold
 * is never used by it, so it is not reported as its identity.
 */
async function profileRows(env) {
  const records = await listRegistered(env);
  const probes = await Promise.all(
    records.map((record) => (isLocalServer(record) ? LOCAL_PROBE : probeProfile(record))),
  );
  return records.map((record, index) => ({
    record,
    probe: record.provider === "zai" ? { ...probes[index], identity: null } : probes[index],
  }));
}

/** A local server has no login to probe: what a row needs, without one. */
const LOCAL_PROBE = Object.freeze({ signedIn: null, identity: null, credential: "none", service: null });

function signedInText(probe, record = null) {
  if (isLocalServer(record)) return `${describeNetwork(record.network)} model server`;
  if (record?.provider === "zai") return "z.ai coding plan";
  if (probe.signedIn === "unknown") return "unknown (keychain locked?)";
  if (!probe.signedIn) return "signed out";
  return accountLabel(probe.identity) ?? `signed in (${probe.credential})`;
}

/**
 * Which other profiles are signed in to the very same account, by name.
 *
 * Carried on every row because two profiles on one account report one quota,
 * so their numbers match exactly and the rows read as a bug in the numbers
 * rather than as what they are. Every surface that lists profiles can say so.
 * @param {Array<{record: object, probe: object}>} rows
 * @returns {Map<string, string[]>}
 */
/**
 * Which names are one account, the default login included: it can be signed
 * in to the same account as a profile, and then the two rows are one quota.
 */
async function sharedAccounts(rows, env) {
  const fallback = describeIdentity(await readIdentityBlock(configFilePath(env)));
  const groups = sameAccountGroups([
    {
      name: "claude",
      accountUuid: fallback?.accountUuid ?? null,
      organizationUuid: fallback?.organizationUuid ?? null,
    },
    ...rows.map(({ record, probe }) => ({
      name: record.name,
      accountUuid: probe.identity?.accountUuid ?? null,
      organizationUuid: probe.identity?.organizationUuid ?? null,
    })),
  ]);
  const byName = new Map();
  for (const names of groups) {
    for (const name of names)
      byName.set(
        name,
        names.filter((other) => other !== name),
      );
  }
  return byName;
}

/** One line per profile, for `profile list` and for `zclaude self info`. */
export async function profileSummaries(env) {
  const rows = await profileRows(env);
  const shared = await sharedAccounts(rows, env);
  return Promise.all(
    rows.map(async ({ record, probe }) => ({
      name: record.name,
      provider: record.provider,
      dir: record.dir,
      share: record.share,
      signedIn: probe.signedIn,
      identity: probe.identity,
      accountKey: await usageKeyOf({ name: record.name, provider: record.provider, dir: record.dir }),
      credential: probe.credential,
      account: signedInText(probe, record),
      sameAccountAs: shared.get(record.name) ?? [],
      binding: bindingSummary(record, probe.identity),
      ...(isLocalServer(record) && {
        primary: false,
        url: record.url,
        network: record.network,
        local: record.network !== "internet",
        model: record.model,
        equivalent: record.equivalent,
      }),
    })),
  );
}

/**
 * Which account this profile is for, and whether it is holding it.
 *
 * On every row because the answer is invisible otherwise: a drifted profile is
 * signed in, reports numbers and looks entirely healthy, and the numbers belong
 * to somebody else's plan.
 */
function bindingSummary(record, identity) {
  const { state, bound, found } = accountState(record, identity);
  return {
    state,
    boundTo: bound ? describeBinding(bound) : null,
    signedInAs: found ? describeBinding(found) : null,
  };
}

/** What the usage layer needs to look each of these profiles up. */
function usageRecordsFor(rows) {
  // A server of your own has no plan and no windows: nothing to look up.
  return rows
    .filter(({ record }) => !isLocalServer(record))
    .map(({ record }) => ({ name: record.name, provider: record.provider, dir: record.dir }));
}

/**
 * The default login as a row of its own: the login plain `claude` and the
 * editor use, which zclaude reads and never changes. Listed first, so every
 * account on the machine is in one place.
 */
async function defaultLoginSummary(env, { platform = process.platform } = {}) {
  const dir = defaultLoginDir(env);
  const identity = describeIdentity(await readIdentityBlock(configFilePath(env)));
  /** @type {boolean | "unknown"} */
  let signedIn = await stat(credentialFilePath(dir))
    .then(() => true)
    .catch(() => false);
  if (!signedIn && platform === "darwin") {
    signedIn = await credentialExists({ service: DEFAULT_CREDENTIAL_SERVICE, env }).catch(() => "unknown");
  }
  const label = accountLabel(identity);
  const changed = await noticeDefaultLogin(accountKey(identity), label, env);
  return {
    name: "claude",
    builtin: true,
    provider: "anthropic",
    dir,
    signedIn,
    identity,
    accountKey: await usageKeyOf(defaultLoginRecord(env)),
    account: label ?? (signedIn === true ? "signed in" : "not signed in"),
    since: changed.since,
    previous: changed.previous,
  };
}

/**
 * The default login is the one slot zclaude does not own: `claude /login`,
 * the editor's sign-in, anything at all can put another account in it. So the
 * account it held is remembered, and a change is noticed and said, with when.
 * Every number about the slot is already filed by account (usage/index.js),
 * so nothing measured before the change is credited to the account after it;
 * this is what lets a person see that it happened.
 * @returns {Promise<{since: string | null, previous: string | null}>}
 */
async function noticeDefaultLogin(key, label, env) {
  const state = await readState(env).catch(() => ({}));
  const seen = state.defaultLogin && typeof state.defaultLogin === "object" ? state.defaultLogin : null;
  if (seen?.key === key) return { since: seen.since ?? null, previous: seen.previous ?? null };
  const now = new Date().toISOString();
  const previous = seen ? (seen.label ?? "signed out") : null;
  const next = { key, label: label ?? null, since: seen ? now : null, previous };
  await writeState({ defaultLogin: next }, env).catch((error) => log.debug("profile", "state not saved", { error }));
  if (seen) log.warn("profile", "the default login changed outside zclaude", { from: previous, to: label });
  return { since: next.since, previous };
}

/** What a listing row says after the account: sharing, the default login, or a local server's model. */
function rowTail(one, local) {
  if (local) return `load balancing only · ${describeModel(one.row.record.model, one.row.record.equivalent)}`;
  return one.share ? `shares ${describeShare(one.share)}` : "your default login, never changed by zclaude";
}

async function cmdList({ env, options }) {
  const rows = await profileRows(env);
  const builtin = await defaultLoginSummary(env);
  // Usage costs a network call per profile, so it happens only when asked for.
  const usage = options.usage
    ? await usageForAll([defaultLoginRecord(env), ...usageRecordsFor(rows)], { env, force: Boolean(options.force) })
    : null;
  if (options.json) {
    const shared = await sharedAccounts(rows, env);
    const summaries = [{ ...builtin, sameAccountAs: shared.get("claude") ?? [] }, ...(await profileSummaries(env))];
    const payload = usage ? summaries.map((row) => ({ ...row, usage: usage[row.name] ?? null })) : summaries;
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return EXIT.OK;
  }
  // Columns are sized from the content: an account is an email plus its
  // organization, which is how two profiles on one login stay distinguishable,
  // and that is wider than any fixed guess.
  const printed = [
    { name: "claude", provider: "default", account: builtin.account, share: null, row: null },
    ...rows.map(({ record, probe }) => ({
      name: record.name,
      provider: record.provider,
      account: signedInText(probe, record),
      share: record.share,
      row: { record, probe },
    })),
  ];
  const width = Math.max(...printed.map((one) => one.name.length), 4);
  const accountWidth = Math.max(...printed.map((one) => one.account.length), 12);
  const grey = (text) => paint(text, "grey", process.stdout);
  const shared = await sharedAccounts(rows, env);
  const indent = " ".repeat(width + 2);
  for (const one of printed) {
    const local = isLocalServer(one.row?.record);
    const tail = rowTail(one, local);
    process.stdout.write(
      `${one.name.padEnd(width)}  ${one.provider.padEnd(9)} ${one.account.padEnd(accountWidth)}  ${grey(tail)}\n`,
    );
    // Two profiles on one account report one quota, so their rows carry the
    // same numbers. Said here, that is a fact; left unsaid it reads as a bug.
    const twin = shared.get(one.name) ?? [];
    if (!one.row && builtin.previous)
      process.stdout.write(
        `${indent}${grey(`signed in outside zclaude ${builtin.since ? `at ${builtin.since}` : ""}; was ${builtin.previous}`)}\n`,
      );
    if (twin.length > 0) {
      process.stdout.write(
        `${indent}${grey(`the same account as ${twin.join(", ")}, so both rows report one quota`)}\n`,
      );
    }
    const binding = one.row ? bindingSummary(one.row.record, one.row.probe.identity) : null;
    if (binding?.state === "drifted") {
      process.stdout.write(
        `${indent}${grey(`signed in to the wrong account: this profile is for ${binding.boundTo}`)}\n`,
      );
    }
    if (usage && local) process.stdout.write(`${indent}${grey("no limits: your own machine")}\n`);
    else if (usage) writeUsageLines(usage[one.name], one.name, { indent, grey, builtin: !one.row });
  }
  if (rows.length === 0) info("No profiles yet. `zclaude account add` makes one.");
  return EXIT.OK;
}

/**
 * A row's usage on lines of its own: an account plus three windows and their
 * reset times does not fit in 80 columns, and this is the surface with room.
 */
function writeUsageLines(usage, name, { indent, grey, builtin }) {
  const windows = usageRows(usage);
  if (windows.length === 0) {
    const numbers = formatUsage(usage);
    if (numbers) process.stdout.write(`${indent}${grey(numbers)}\n`);
    // "login expired" on its own leaves you to go and look up the cure.
    const hint = signInHint(usage, builtin ? { id: name, builtin: true } : name);
    if (hint) process.stdout.write(`${indent}${grey(`fix it: ${hint.how}`)}\n`);
    return;
  }
  for (const window of windows) {
    const text = `${window.label.padEnd(12)} ${String(window.pct).padStart(3)}%  ${window.resets}`.trimEnd();
    process.stdout.write(`${indent}${grey(text)}\n`);
  }
  const credits = formatCredits(usage?.credits);
  if (credits) process.stdout.write(`${indent}${grey(credits)}\n`);
}

// --------------------------------------------------------------------- show

/** A profile's probe; a Z.ai profile is a key, so an Anthropic login its directory holds is unused. */
async function probeFor(record) {
  const probe = await probeProfile(record);
  return record.provider === "zai" ? { ...probe, identity: null } : probe;
}

/** Where an Anthropic profile's login lives, and whose it is. */
function anthropicLoginLines(probe, payload, { label, grey }) {
  return [
    `${label("credential")}${probe.credential} ${grey(`(service ${payload.credentialService})`)}`,
    probe.identity?.email
      ? `${label("signed in as")}${probe.identity.email}`
      : `${label("signed in")}${signedInText(probe)}`,
  ];
}

/** What `claude auth status` says about an Anthropic profile, or null. */
function anthropicAuth(record, bin, env) {
  return bin && record.provider === "anthropic" ? authStatus(record.dir, { bin, env }) : Promise.resolve(null);
}

async function cmdShow({ args, env, options }) {
  const record = await requireProfile(args[0], env);
  if (isLocalServer(record)) return showLocal(record, options);
  const probe = await probeFor(record);
  const detached = await detachedShares({ configDir: record.dir, share: record.share });
  const zai = record.provider === "zai" ? await loadCredential({ env, profile: record.name }) : null;
  const bin = claudeOrNull(env);
  const auth = await anthropicAuth(record, bin, env);
  const payload = {
    name: record.name,
    provider: record.provider,
    dir: record.dir,
    share: record.share,
    createdAt: record.createdAt ?? null,
    credentialService: claudeCredentialService(record.dir),
    credential: probe.credential,
    identity: probe.identity,
    binding: bindingSummary(record, probe.identity),
    detachedShares: detached,
    zaiKey: zai ? { source: zai.source, key: mask(zai.apiKey), email: zai.email || null } : null,
    authStatus: auth,
  };
  if (options.json) {
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return EXIT.OK;
  }
  const grey = (text) => paint(text, "grey", process.stdout);
  const label = (text) => grey(text.padEnd(16));
  const lines = [
    `${label("profile")}${record.name}`,
    `${label("provider")}${providerLabel(record.provider)}`,
    `${label("config dir")}${record.dir}`,
    `${label("shares")}${describeShare(record.share)}`,
    ...(record.provider === "anthropic" ? anthropicLoginLines(probe, payload, { label, grey }) : []),
    probe.identity?.organization ? `${label("organization")}${probe.identity.organization}` : null,
    payload.binding.boundTo ? `${label("is for")}${payload.binding.boundTo}` : null,
    payload.binding.state === "drifted"
      ? `${label("")}${grey(`signed in to the wrong account; \`zclaude account login ${record.name}\` or \`… rebind ${record.name}\``)}`
      : null,
    zai ? `${label("z.ai key")}${zai.source} ${mask(zai.apiKey)}${zai.email ? ` · ${zai.email}` : ""}` : null,
    detached.length > 0
      ? `${label("detached")}${detached.join(", ")} ${grey("(no longer shared; run `zclaude account check --fix`)")}`
      : null,
    auth
      ? `${label("claude auth")}${auth.loggedIn ? `${auth.email ?? "signed in"}${auth.subscriptionType ? ` (${auth.subscriptionType})` : ""}` : "signed out"}`
      : null,
  ];
  process.stdout.write(`${lines.filter(Boolean).join("\n")}\n`);
  return EXIT.OK;
}

function claudeOrNull(env) {
  try {
    return requireClaude({ env });
  } catch {
    return null;
  }
}

// ----------------------------------------------------------- login / logout

async function cmdLoginProfile(context) {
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

/**
 * Accept the account a profile is holding now as the one it is for.
 *
 * The escape hatch the refusal points at, and the way an older profile that
 * predates bindings acquires one. Deliberate by design: it is the one place
 * that changes what a profile means, so it is a command you type rather than
 * something that happens to you.
 */
async function cmdRebind({ args, env }) {
  const record = await requireProfile(args[0], env, "be bound to an account");
  if (record.provider !== "anthropic") {
    throw usageError(
      `"${record.name}" is a Z.ai profile. Its login is an endpoint and a key, which name no account to bind to.`,
    );
  }
  const identity = await readIdentity(record.dir);
  const found = bindingFrom(identity);
  if (!found) {
    throw usageError(
      `"${record.name}" is not signed in to an account that names itself, so there is nothing to bind to.`,
      `Run \`zclaude account login ${record.name}\` first.`,
    );
  }
  if (sameBinding(record.account ?? null, found)) {
    info(`"${record.name}" is already for ${describeBinding(found)}.`);
    return EXIT.OK;
  }
  const taken = boundElsewhere(await otherAccounts(record.name, env), found);
  if (taken) {
    throw usageError(
      `${describeBinding(found)} is already "${taken}".`,
      `Two profiles on one account share one quota and report the same usage. Rebind or remove "${taken}" first.`,
    );
  }
  const was = record.account ? describeBinding(record.account) : null;
  await bindAccount(record, found, env);
  success(`"${record.name}" is now for ${describeBinding(found)}${was ? `, and no longer for ${was}` : ""}.`);
  return EXIT.OK;
}

async function cmdLogoutProfile({ args, env }) {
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
  if (code === 0) success(`"${record.name}" is signed out. Your other profiles and your default login are untouched.`);
  return code;
}

// ------------------------------------------------------------------- remove

/** Sessions running on a profile right now, started by zclaude or not. */
async function sessionsOn(name, env) {
  const sessions = await allSessions({ env, reap: false }).catch(() => []);
  return sessions.filter((session) => session.profile === name);
}

/**
 * Remove a profile: its login, its directory and its registry entry. Shared
 * items are symlinks into ~/.claude, so removing the directory never reaches
 * them. A profile with a session running is refused without --force: deleting
 * the directory under a live Claude Code would leave it writing into nothing.
 */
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

async function cmdRemove({ args, options, env, interactive, platform = process.platform }) {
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
  } else if (record.dir && (await forgetCredential(record.dir, { platform }))) {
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
async function cmdRename({ args, env }) {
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

// -------------------------------------------------------------- shell / env

const SHELL_WARNING = [
  "Everything started from this shell inherits the profile, including editors.",
  "Launching `code .` here would move the VS Code extension onto this profile's login.",
].join("\n");

async function cmdShell({ args, env, interactive }) {
  const record = await requireProfile(args[0], env, "run a session");
  if (!interactive) throw usageError("`zclaude account shell` needs an interactive terminal.");
  const prepared = await prepareLaunch(record, env);
  reportPreparation(prepared, record);
  const shell = env.SHELL || (process.platform === "win32" ? "powershell.exe" : "/bin/sh");
  const childEnv = buildProfileEnv({
    baseEnv: env,
    configDir: prepared.configDir,
    extra: { ZCLAUDE_PROFILE: record.name },
  });
  info(`Starting ${shell} pinned to "${record.name}". Type exit to come back.`);
  warn(SHELL_WARNING);
  log.info("profile", "profile shell", { name: record.name, shell });
  return new Promise((resolve, reject) => {
    const child = spawn(shell, [], { stdio: "inherit", env: childEnv });
    child.on("error", (error) => reject(usageError(`Could not start ${shell}: ${error.message}`)));
    child.on("exit", (code) => {
      info(`Left the "${record.name}" shell.`);
      resolve(code ?? EXIT.OK);
    });
  });
}

/**
 * The lines a shell would evaluate. PowerShell is the one that matters: `export`
 * is a syntax error there, so a Windows user would get a broken shell rather
 * than a pinned one.
 * @param {Record<string, string>} values
 */
export function exportLines(values, { platform = process.platform, shell = "" } = {}) {
  const powershell = platform === "win32" && !/(?:bash|zsh|sh|fish)(?:\.exe)?$/iu.test(shell);
  return Object.entries(values).map(([key, value]) =>
    powershell ? `$env:${key} = ${JSON.stringify(value)}` : `export ${key}=${JSON.stringify(value)}`,
  );
}

async function cmdEnv({ args, env, platform = process.platform }) {
  const record = await requireProfile(args[0], env, "run a session");
  const prepared = await prepareLaunch(record, env);
  reportPreparation(prepared, record);
  process.stderr.write(`# ${SHELL_WARNING.replaceAll("\n", "\n# ")}\n# Prefer: zclaude account shell ${record.name}\n`);
  const lines = exportLines(
    { CLAUDE_CONFIG_DIR: prepared.configDir, ZCLAUDE_PROFILE: record.name },
    { platform, shell: env.SHELL ?? "" },
  );
  for (const line of lines) process.stdout.write(`${line}\n`);
  return EXIT.OK;
}

// ------------------------------------------------------------------- doctor

async function missing(path) {
  return !(await stat(path)
    .then(() => true)
    .catch(() => false));
}

async function checkProfile(record, env) {
  if (isLocalServer(record)) return checkLocal(record);
  /** @type {{what: string, fix?: string}[]} */
  const problems = [];
  if (await missing(record.dir)) {
    problems.push({
      what: `${record.dir} is gone`,
      fix: `Recreate it with \`zclaude account add ${record.name}\` after \`zclaude account remove ${record.name}\`. An empty directory at the same path would reuse the old credential.`,
    });
    return problems;
  }
  const detached = await detachedShares({ configDir: record.dir, share: record.share });
  if (detached.length > 0) {
    problems.push({
      what: `${record.name}: ${detached.join(", ")} stopped being shared (a write replaced the link)`,
      fix: "Run `zclaude account check --fix` to relink after moving the local copy aside.",
    });
  }
  if (CLAUDE_COMMANDS.includes(record.name)) {
    problems.push({
      what: `${record.name}: shares a name with a claude command, so \`zclaude ${record.name}\` starts the profile`,
      fix: `Use \`zclaude -- ${record.name}\` to reach claude's own command, or rename the profile.`,
    });
  }
  const probe = await probeProfile(record);
  if (probe.credential === "file")
    problems.push({ what: `${record.name}: credentials are in a plaintext file, not the Keychain` });
  else if (probe.credential === "unknown")
    problems.push({ what: `${record.name}: the Keychain could not be read (locked, or running over SSH)` });
  if (record.provider === "zai" && !(await loadCredential({ env, profile: record.name })))
    problems.push({ what: `${record.name}: no Z.ai key stored`, fix: `Run \`zclaude account login ${record.name}\`.` });
  return problems;
}

async function environmentChecks(env) {
  const pinned = typeof env.CLAUDE_CONFIG_DIR === "string" && env.CLAUDE_CONFIG_DIR.trim();
  const inherited = overridingAuthVars(env);
  const managed = await Promise.all(
    managedSettingsPaths().map(async (path) =>
      (await missing(path))
        ? null
        : {
            what: `Managed settings are in force (${path})`,
            fix: "These are machine-wide policy and apply to every profile, including personal ones. No profile can opt out.",
          },
    ),
  );
  return [
    pinned
      ? {
          what: `This shell exports CLAUDE_CONFIG_DIR=${env.CLAUDE_CONFIG_DIR}`,
          fix: "Your default Claude Code login is unreachable from here. Unset it, or use `zclaude account shell` instead of a pinned shell.",
        }
      : null,
    inherited.length > 0
      ? {
          what: `${inherited.join(", ")} is set in this shell`,
          fix: "Those override an account login for every profile. Unset them unless you meant to use an API key.",
        }
      : null,
    ...managed,
  ].filter(Boolean);
}

/**
 * Two profiles signed in to one account. Legitimate for a moment — the same
 * login registered twice — but they share a quota, so rotation between them
 * moves nothing and their usage rows match to the percentage point. It is
 * nearly always a sign-in that picked the wrong organisation: one address can
 * hold a company seat and a personal subscription, and the consent screen
 * offers both.
 */
async function checkSharedAccounts(env) {
  const rows = await profileRows(env);
  return sameAccountGroups(
    rows.map(({ record, probe }) => ({
      name: record.name,
      accountUuid: probe.identity?.accountUuid ?? null,
      organizationUuid: probe.identity?.organizationUuid ?? null,
    })),
  ).map((names) => ({
    what: `${names.join(" and ")} are signed in to the same account, so they share one quota and report the same usage`,
    fix: `One address can hold two accounts in two organisations. \`zclaude account login ${names.at(-1)}\` and pick the other organisation, or remove the profile you do not need.`,
  }));
}

/**
 * A profile signed in to an account it is not for.
 *
 * It cannot happen through `zclaude account login` any more, which undoes such
 * a sign-in. It can still happen from outside: `/logout` inside a session, or
 * a plain `claude` run with that config directory. Everything zclaude says
 * about the profile afterwards — its usage, its plan size, whether rotation
 * should send work to it — describes the wrong account.
 */
async function checkDrift(records) {
  const problems = [];
  for (const record of records) {
    if (record.provider !== "anthropic" || !record.account) continue;
    const { state, bound, found } = accountState(record, await readIdentity(record.dir));
    if (state !== "drifted") continue;
    problems.push({
      what: `${record.name} is for ${describeBinding(bound)} but is signed in as ${describeBinding(found)}`,
      fix: `\`zclaude account login ${record.name}\` to sign back in as the right one, or \`zclaude account rebind ${record.name}\` to accept the change.`,
    });
  }
  return problems;
}

async function cmdDoctor({ env, options }) {
  const records = await listRegistered(env);
  /** @type {{what: string, fix?: string}[]} */
  const found = [
    ...(await environmentChecks(env)),
    ...(await checkSharedAccounts(env)),
    ...(await checkDrift(records)),
  ];
  for (const record of records) found.push(...(await checkProfile(record, env)));

  if (options.fix) {
    for (const record of records) {
      // A model server has no config directory to relink.
      if (isLocalServer(record)) continue;
      const prepared = await prepareLaunch(record, env);
      if (prepared.occupied.length > 0)
        warn(`${record.name}: ${prepared.occupied.join(", ")} hold local copies, so they were left alone.`);
    }
    info("Relinked what could be relinked.");
  }
  if (found.length === 0) {
    success(`Checked ${records.length} profile${records.length === 1 ? "" : "s"}. Nothing looks wrong.`);
    return EXIT.OK;
  }
  for (const problem of found) {
    warn(problem.what);
    if (problem.fix) info(`  ${problem.fix}`);
  }
  log.info("profile", "doctor", { problems: found.map((problem) => problem.what) });
  return EXIT.OK;
}

// ----------------------------------------------------------------- shared

/**
 * Forget every profile's credentials, for `self-uninstall`. The profile
 * directories go with ~/.zclaude; the credential items live outside it, so
 * they have to be removed by name or they linger in the Keychain forever.
 */
export async function forgetAllProfiles(env = process.env, { platform = process.platform } = {}) {
  const records = await listRegistered(env);
  const forgotten = [];
  for (const record of records) {
    if (isLocalServer(record)) continue;
    if (record.provider === "zai") {
      const { removed } = await deleteCredential({ env, profile: record.name });
      if (removed.length > 0) forgotten.push(`${record.name} (Z.ai key)`);
    } else if (await forgetCredential(record.dir, { platform })) {
      forgotten.push(`${record.name} (${claudeCredentialService(record.dir)})`);
    }
  }
  return { profiles: records.map((record) => record.name), forgotten };
}

/** Machine-wide policy files for this platform. */
function managedSettingsPaths(platform = process.platform) {
  return MANAGED_SETTINGS_PATHS[platform] ?? [];
}

/** Tell the user what a launch had to work around. */
function reportPreparation(prepared, record) {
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
  if (prepared.preserved)
    warn(`${record.name}: its own settings.json was kept at ${prepared.preserved}; it now uses your shared settings.`);
  if (prepared.settingsError) warn(`${record.name}: ${prepared.settingsError}`);
}

// ------------------------------------------------------------ local servers

/**
 * `account add <name> --provider vllm --url <base> [--model id] [--class c]`:
 * one model on a server of your own and the Claude class it stands in for. It
 * answers that class and every class below it through the router, and is never
 * an account (profiles/local.js). A server hosting several models asks which;
 * the class is asked too, sonnet suggested.
 */
async function addLocalProfile({ name, options, env, interactive }) {
  const url = serverUrl(options.url ?? (interactive ? await askServerUrl() : null));
  info(`Asking ${url} what it serves…`);
  const where = await locateServer(url);
  const served = await listServerModels(url).catch((error) => {
    throw usageError(`Could not use ${url}: ${error.message}`);
  });
  if (served.length === 0) throw usageError(`${url} serves no model.`);
  let chosen = chooseModel(served, options.model ?? null);
  if (!chosen) {
    if (!interactive)
      throw usageError(
        `${url} serves ${served.map((one) => one.id).join(", ")}.`,
        "Name the one this profile is for with --model <id>.",
      );
    chosen = await askServedModel(served);
  }
  const equivalent =
    parseEquivalent(options.class) ?? (interactive ? await askEquivalent(chosen.id) : DEFAULT_EQUIVALENT);
  info(`Checking whether ${chosen.id} answers tool calls…`);
  const model = await inspectModel({ url, model: chosen });
  const record = await putRegistered({ name, provider: "vllm", url, network: where.network, model, equivalent }, env);
  success(`Added "${record.name}": a ${describeNetwork(record.network)} model server.`);
  info(`  ${describeModel(record.model, record.equivalent)}`);
  if (!model.tools)
    warn(`  It gets only requests without tools, which leaves out most subagent work: ${model.toolsDetail}`);
  if (record.network === "internet")
    warn("  It is not on this machine, your LAN or a VPN, so requests to it cross the internet.");
  if (record.equivalent === "opus" || record.equivalent === "fable")
    info(
      `  The main agent's ${record.equivalent}-class work stays on Claude: it reaches this server only where you route that class to the alternates.`,
    );
  info("  It takes work when the router is on (`zclaude router on`).");
  return record.name;
}

/** `account show` for a local server: where it is and what answers each class. */
function showLocal(record, options) {
  const payload = {
    name: record.name,
    provider: record.provider,
    primary: false,
    url: record.url,
    network: record.network,
    local: record.network !== "internet",
    model: record.model,
    equivalent: record.equivalent,
    createdAt: record.createdAt ?? null,
  };
  if (options.json) {
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return EXIT.OK;
  }
  const grey = (text) => paint(text, "grey", process.stdout);
  const label = (text) => grey(text.padEnd(16));
  const lines = [
    `${label("profile")}${record.name}`,
    `${label("provider")}local model server ${grey("(load balancing only: never a session's account)")}`,
    `${label("url")}${record.url}`,
    `${label("network")}${describeNetwork(record.network)}`,
    `${label("model")}${describeModel(record.model, record.equivalent)}`,
    `${label("answers")}${record.equivalent}-class requests and every class below, where the route table sends them`,
  ];
  process.stdout.write(`${lines.join("\n")}\n`);
  return EXIT.OK;
}

/** `account check` for a local server: it still answers, and still serves what it maps. */
async function checkLocal(record) {
  const problems = [];
  const served = await listServerModels(record.url).catch((error) => {
    problems.push({
      what: `${record.name}: ${record.url} is not answering (${error.message})`,
      fix: record.network === "vpn" ? "Is the VPN up?" : "Is the server running?",
    });
    return null;
  });
  if (!served) return problems;
  if (served.every((one) => one.id !== record.model.id))
    problems.push({
      what: `${record.name}: ${record.url} no longer serves ${record.model.id}`,
      fix: `\`zclaude account remove ${record.name}\` and add it again for the model it serves now.`,
    });
  return problems;
}

const SUBCOMMANDS = {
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
};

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

/**
 * Check which account a profile is about to run as, and say so when it is not
 * the one the profile means.
 *
 * Warned rather than refused. A profile's account can change from outside
 * zclaude — `/logout` in a session, a plain `claude` in that directory — and
 * refusing to start would leave somebody mid-task with no way to run anything
 * while they sorted it out. What is at stake is the reporting, not the session:
 * the usage row, the plan size and every rotation decision would describe the
 * wrong account.
 *
 * A profile with no binding acquires one here. That is the migration path for
 * everything created before bindings existed, and the first launch is the
 * earliest honest moment: it is when the profile is being used as that account.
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
