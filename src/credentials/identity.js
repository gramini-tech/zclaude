// The `oauthAccount` block of a Claude Code config file, and nothing else in it.
//
// Claude Code keeps the signed-in account's identity there (email, account and
// organisation uuids, seat and plan tier) beside about ninety other keys:
// project trust, tool permissions, MCP servers, the machine id. zclaude reads
// the block to say which account a login is, and writes it in one place only:
// putting a profile's own previous identity back when a sign-in landed on the
// wrong account. The default login's `~/.claude.json` is never written.
//
// Any write is read, replace exactly one key, write back. Replacing the file
// wholesale is how a tool loses somebody's `projects` and `mcpServers`.

import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";

import { log } from "../logger.js";
import { writeTextAtomic } from "../store.js";

const CONFIG_BASENAME = ".claude.json";

/**
 * The default login's config file, `~/.claude.json`, beside the default config
 * directory rather than inside it.
 *
 * CLAUDE_CONFIG_DIR is deliberately ignored: this names the default login, and
 * the shell running zclaude may itself be inside a profile session with the
 * variable set. Pairing a profile's identity with the default Keychain item is
 * how an earlier version wrote one account's credential over another's.
 * @param {NodeJS.ProcessEnv} [env]
 */
export function configFilePath(env = process.env) {
  return join(env.HOME || homedir(), CONFIG_BASENAME);
}

/**
 * The config file inside a given config directory, for a profile rather than
 * the default login. The basename lives here so no other module has to name it.
 * @param {string} dir
 */
export function configFileIn(dir) {
  return join(dir, CONFIG_BASENAME);
}

/**
 * Read the whole config. Returns null when it cannot be parsed, so a caller can
 * refuse rather than write over something it does not understand.
 * @param {string} path
 */
async function readConfig(path) {
  let text;
  try {
    text = await readFile(path, "utf8");
  } catch (error) {
    if (error?.code === "ENOENT") return { missing: true, config: null, text: null };
    throw error;
  }
  try {
    return { missing: false, config: JSON.parse(text), text };
  } catch {
    return { missing: false, config: null, text };
  }
}

/** The account Claude Code believes it is signed in as, or null. */
export async function readIdentityBlock(path) {
  const { config } = await readConfig(path);
  const account = config?.oauthAccount;
  return account && typeof account === "object" ? account : null;
}

/** A description of an identity block that a list can print. */
export function describeIdentity(account) {
  if (!account) return null;
  return {
    email: typeof account.emailAddress === "string" ? account.emailAddress : null,
    organization: typeof account.organizationName === "string" ? account.organizationName : null,
    organizationUuid: typeof account.organizationUuid === "string" ? account.organizationUuid : null,
    accountUuid: typeof account.accountUuid === "string" ? account.accountUuid : null,
    seat: typeof account.seatTier === "string" ? account.seatTier : null,
    // The same plan size as the credential's `rateLimitTier`, cached here when
    // the profile was last used. `organizationRateLimitTier` is an opaque name
    // ("default_raven" on this machine) that maps to nothing published, so it
    // is carried for diagnosis and never used to size anything.
    tier: typeof account.userRateLimitTier === "string" ? account.userRateLimitTier : null,
    organizationTier: typeof account.organizationRateLimitTier === "string" ? account.organizationRateLimitTier : null,
  };
}

/**
 * The account an identity names, or null when it names none.
 *
 * Both uuids are required. One address can hold two accounts: a company seat
 * and a personal plan share an `accountUuid` and differ in organisation, and
 * are metered apart. One uuid alone is exactly the case this exists to tell
 * apart, so it is not an account. Every per-account fact (usage, a header
 * reading, a running session, a profile's binding) is filed under this and
 * never under a profile name or the word "claude": the default login's slot
 * can be signed in to another account by anything on the machine, and the
 * numbers must follow the account, not the slot.
 * @param {{accountUuid?: unknown, organizationUuid?: unknown, email?: unknown, organization?: unknown} | null | undefined} identity
 * @returns {{accountUuid: string, organizationUuid: string, email: string | null, organization: string | null} | null}
 */
export function bindingFrom(identity) {
  const accountUuid = typeof identity?.accountUuid === "string" ? identity.accountUuid : "";
  const organizationUuid = typeof identity?.organizationUuid === "string" ? identity.organizationUuid : "";
  if (!accountUuid || !organizationUuid) return null;
  return {
    accountUuid,
    organizationUuid,
    email: typeof identity?.email === "string" ? identity.email : null,
    organization: typeof identity?.organization === "string" ? identity.organization : null,
  };
}

/** The one name of an account: both uuids. Null when the identity names none. */
export function accountKey(identity) {
  const account = bindingFrom(identity);
  return account ? `${account.accountUuid}/${account.organizationUuid}` : null;
}

/**
 * Names grouped by the account they are signed in as, for the groups with more
 * than one name in them. The same account under two names is not two accounts:
 * its two rows report one pool, so identical numbers on both are the truth and
 * look like a bug.
 * @param {Array<{name: string, accountUuid?: string | null, organizationUuid?: string | null}>} accounts
 * @returns {string[][]}
 */
export function sameAccountGroups(accounts) {
  /** @type {Map<string, string[]>} */
  const seen = new Map();
  for (const account of accounts) {
    const key = accountKey(account);
    if (!key) continue;
    const names = seen.get(key) ?? [];
    names.push(account.name);
    seen.set(key, names);
  }
  return [...seen.values()].filter((names) => names.length > 1);
}

/**
 * Replace the identity block, leaving every other key exactly as it was.
 * Written through the one atomic writer (store.js), so a crash leaves either
 * the old file or the new one. The caller holds the config lock while this
 * runs. The file is inside a directory that exists: it was read first.
 * @param {string} path
 * @param {object | null} account the block to install, or null to remove it
 */
export async function writeIdentityBlock(path, account) {
  const { config, missing, text } = await readConfig(path);
  if (config === null && !missing) {
    throw new Error(`${path} is not valid JSON. Nothing was changed; move it aside and sign in again to rebuild it.`);
  }
  const before = config ?? {};
  const next = { ...before };
  if (account) next.oauthAccount = account;
  else delete next.oauthAccount;
  await writeTextAtomic(path, `${JSON.stringify(next, null, 2)}\n`);
  log.info("swap", "identity block written", {
    path,
    keysBefore: Object.keys(before).length,
    keysAfter: Object.keys(next).length,
    hadText: Boolean(text),
    email: describeIdentity(account)?.email ?? null,
  });
  return { keys: Object.keys(next).length };
}
