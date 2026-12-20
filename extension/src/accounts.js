// The account list as the daemon gives it (`GET profiles`, `GET use`), and what is read
// off it: names, pins, who is busy, who answers for whom.
//
// Pure: no VS Code, no child processes. hover.js and menu.js draw from here.

"use strict";

/** The name `zclaude account list` gives the login plain `claude` uses. */
const DEFAULT_LOGIN = "claude";

/** The account that is whichever profile the router ranks first when a session starts. */
const AUTO = "auto";

/**
 * The variable zclaude 0.3 wrote into `claudeCode.environmentVariables` to pin
 * a workspace. Read only to move such a pin to `zclaude pin` and remove it.
 */
const CONFIG_DIR_VAR = "CLAUDE_CONFIG_DIR";
/**
 * The account line for a profile, as `zclaude account list --json` gives it.
 * A Z.ai profile has no Anthropic login, so zclaude reports it as signed out;
 * saying that here would be wrong, since its key is somewhere else entirely.
 */
function accountOf(profile) {
  if (profile.provider === "zai") return "Z.ai coding plan";
  if (profile.account) return profile.account;
  if (profile.identity?.email) return profile.identity.email;
  return "signed out";
}

const STATES = {
  unauthorized: "sign in to see usage",
  dead: "login expired",
  throttled: "usage rate limited",
  offline: "usage unavailable",
  unknown: "",
};

/** The two states a sign-in fixes, and nothing else does. Mirrors `signInHint`. */
const NEEDS_SIGN_IN = new Set(["unauthorized", "dead"]);

/** A directory compared without a trailing slash, which settings often carry. */
function normaliseDir(dir) {
  const text = String(dir ?? "").trim();
  let end = text.length;
  while (end > 1 && (text[end - 1] === "/" || text[end - 1] === "\\")) end -= 1;
  return text.slice(0, end);
}

/**
 * The CLAUDE_CONFIG_DIR a `claudeCode.environmentVariables` array sets, or null.
 * @param {unknown} variables
 */
function configDirOf(variables) {
  if (!Array.isArray(variables)) return null;
  const entry = variables.find((one) => one?.name === CONFIG_DIR_VAR);
  return typeof entry?.value === "string" && entry.value.trim() ? entry.value : null;
}

/** The array without CLAUDE_CONFIG_DIR, or null when nothing is left and the setting should go. */
function withoutConfigDir(variables) {
  const others = (Array.isArray(variables) ? variables : []).filter((one) => one?.name !== CONFIG_DIR_VAR);
  return others.length > 0 ? others : null;
}

/** The profile whose config directory is `dir`, or null for one zclaude does not know. */
function profileForDir(dir, entries) {
  if (!dir) return null;
  const wanted = normaliseDir(dir);
  const match = entries.find((entry) => entry.name !== DEFAULT_LOGIN && normaliseDir(entry.dir) === wanted);
  return match?.name ?? null;
}

/** The deepest pinned folder containing `folder`, as `zclaude exec` resolves it. */
function pinFor(folder, pins) {
  if (!folder) return null;
  const here = normaliseDir(folder);
  let best = null;
  const entries = Object.entries(pins ?? {});
  for (const [dir, account] of entries) {
    const root = normaliseDir(dir);
    const inside = here === root || here.startsWith(root.endsWith("/") ? root : `${root}/`);
    if (inside && (!best || root.length > best.dir.length)) best = { dir: root, account };
  }
  return best;
}

/**
 * The account a Claude Code session started in `folder` gets: the folder's pin,
 * else the machine's active account. `accounts` is `zclaude use --json`.
 * @returns {{account: string, pinned: boolean, followed: boolean}}
 */
function selection(accounts, folder) {
  const pin = pinFor(folder, accounts?.pins);
  const account = pin?.account ?? accounts?.active ?? DEFAULT_LOGIN;
  return { account, pinned: Boolean(pin), followed: Boolean(accounts?.shims?.installed) };
}

/**
 * Running sessions per row, from `zclaude sessions --json`. Counted by the
 * account a row holds now (its `accountKey`), so a default login re-signed to
 * another account does not inherit the sessions of the one it held before,
 * and two rows on one account show one load. A zclaude without account keys
 * is counted by profile name, as it was.
 * @param {Array<{name: string, accountKey?: string | null}>} entries
 * @param {{byAccount?: [string, object][], byProfile?: [string, object][]} | null | undefined} sessions
 * @returns {Record<string, object>}
 */
function busyByName(entries, sessions) {
  const byAccount = new Map(Array.isArray(sessions?.byAccount) ? sessions.byAccount : []);
  const byProfile = new Map(Array.isArray(sessions?.byProfile) ? sessions.byProfile : []);
  const out = {};
  for (const entry of entries) {
    const counts = entry.accountKey && byAccount.size > 0 ? byAccount.get(entry.accountKey) : byProfile.get(entry.name);
    if (counts) out[entry.name] = counts;
  }
  return out;
}

/** The readings `GET usage` gives, `{name: usage}`, put on each entry that has none of its own. */
function withUsage(entries, readings) {
  if (typeof readings !== "object" || !readings) return entries;
  return entries.map((entry) => {
    const reading = readings[entry.name];
    return reading === undefined || entry.usage ? entry : { ...entry, usage: reading };
  });
}

/** `{name: usage}` from the entries, which carry usage once `withUsage` has run. */
function usageByName(entries) {
  return Object.fromEntries(entries.filter((entry) => entry.usage).map((entry) => [entry.name, entry.usage]));
}

/** The default login's entry, which `list --json` puts first. */
function defaultEntry(entries) {
  return entries.find((entry) => entry.name === DEFAULT_LOGIN) ?? null;
}

/** The registered profiles: every entry but the default login. */
function profilesOf(entries) {
  return entries.filter((entry) => entry.name !== DEFAULT_LOGIN);
}

/** "vipinr" for vipinr@x.com, as short as a status bar item can afford. */
function shortLabel(entry) {
  const email = entry?.identity?.email;
  if (email) return email.split("@", 1)[0];
  return null;
}

/**
 * Where each starting account's sessions are answered now, from the router's
 * ledger (`router status --json`, serving.accounts): start name to the account
 * serving it. Empty when the router is off or nothing answered lately.
 * @param {{enabled?: boolean, serving?: {accounts?: Array<{session: string | null, account: string}>}} | null} router
 * @returns {Map<string, string>}
 */
function servedOn(router) {
  const out = new Map();
  if (!router?.enabled) return out;
  const accounts = router.serving?.accounts ?? [];
  for (const one of accounts) if (one.session && one.account) out.set(one.session, one.account);
  return out;
}

/** The accounts answering any session now, each with the starting accounts it is standing in for. */
function inUseBy(router) {
  const out = new Map();
  for (const [session, account] of servedOn(router)) {
    const standing = out.get(account) ?? [];
    if (session !== account) standing.push(session);
    out.set(account, standing);
  }
  return out;
}

/**
 * What tells two profiles on one address apart: the organisation.
 *
 * The full "vipinr@hoomanely.com · Hoomanely Inc" under every name would make
 * the first column wider than the three usage columns put together, and the
 * address is already named in full above the table. The organisation is the
 * part that differs, except when it does not. Two profiles signed in to one
 * account carry the same organisation and the same numbers, so the cell says
 * which other profile this one is, which is the only thing left that differs.
 */
function organisationOf(profile) {
  // A profile signed in to an account it is not for is the one state where the
  // organisation on screen is actively misleading: it is the wrong account's.
  if (profile.binding?.state === "drifted") return "wrong account";
  const twin = profile.sameAccountAs ?? [];
  if (twin.length > 0) return `= ${twin.join(", ")}`;
  const account = accountOf(profile);
  const parts = account.split(" · ");
  return parts.length > 1 ? parts.at(-1) : account;
}

/**
 * Two names for one account, said in a sentence above the table.
 *
 * The table cannot carry this on its own. Both rows report the one quota, so
 * every number matches to the percentage point, and matching numbers with no
 * explanation read as a fault in the numbers rather than as the truth about
 * the accounts. One line per group, whichever row is met first.
 * @param {Array<{name: string, sameAccountAs?: string[], binding?: {state?: string, boundTo?: string, signedInAs?: string}}>} profiles
 * @returns {string[]}
 */
function sharedAccountLines(profiles) {
  const seen = new Set();
  const lines = [];
  for (const profile of profiles) {
    // A profile is an account. One signed in to a different one still answers
    // with numbers, so nothing about the row looks wrong; the numbers are
    // simply another plan's.
    if (profile.binding?.state === "drifted") {
      lines.push(
        `$(warning) ${profile.name} is for ${profile.binding.boundTo} but is signed in as ${profile.binding.signedInAs}. Its numbers are the wrong account's.`,
      );
    }
    const twin = profile.sameAccountAs ?? [];
    if (twin.length === 0) continue;
    // Not `toSorted`: the editor's Node can be 18, where it does not exist.
    const group = [profile.name, ...twin];
    group.sort((a, b) => a.localeCompare(b));
    const key = group.join("|");
    if (seen.has(key)) continue;
    seen.add(key);
    lines.push(`$(info) ${group.join(" and ")} are one account: their rows show one quota.`);
  }
  return lines;
}

/** Claude Code's own VS Code extension, whose sessions zclaude chooses the account for. */
const CLAUDE_CODE_EXTENSION = "anthropic.claude-code";

/** Whether the daemon answered that Claude Code is not installed on this machine. */
function claudeMissing(error) {
  return Boolean(error) && String(error.message).includes("`claude` command was not found");
}

/** The hover when Claude Code is missing: zclaude has nothing to do without it. */
function claudeMissingPanel() {
  return [
    "**zclaude** needs Claude Code, which is not installed on this machine.",
    "",
    "Install it, then reload this window:",
    "",
    "`curl -fsSL https://claude.ai/install.sh | bash`",
  ].join("\n");
}

module.exports = {
  AUTO,
  CLAUDE_CODE_EXTENSION,
  DEFAULT_LOGIN,
  NEEDS_SIGN_IN,
  STATES,
  accountOf,
  busyByName,
  claudeMissing,
  claudeMissingPanel,
  configDirOf,
  defaultEntry,
  inUseBy,
  organisationOf,
  profileForDir,
  profilesOf,
  sharedAccountLines,
  selection,
  servedOn,
  shortLabel,
  usageByName,
  withUsage,
  withoutConfigDir,
};
