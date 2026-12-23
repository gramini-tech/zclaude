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
 * The account line for a profile, as `zclaude account list --json` gives it (a Z.ai
 * profile's line is its plan, a server's is its model: the daemon words every provider).
 */
function accountOf(profile) {
  if (profile.account) return profile.account;
  if (profile.identity?.email) return profile.identity.email;
  return "signed out";
}

/** Why an account has no numbers to show. An answer with numbers in it, stale or not, shows them. */
const STATES = {
  unauthorized: "no reading yet",
  dead: "no reading yet",
  throttled: "no reading yet",
  offline: "usage unavailable",
  unknown: "no reading yet",
};

/** What is wrong with a login only the person can repair, by the daemon's `signIn.why`. */
const SIGN_IN_WHY = Object.freeze({
  expired: "Login expired",
  signedOut: "Signed out",
  wrongAccount: "Signed in to another account",
});

/**
 * What an account needs of the person, or null: what is wrong, and the account to sign in as
 * (null when it has never had one). The daemon decides (`signIn` on each row); every view
 * asks here, so none of them can show a dead login as a healthy one.
 * @returns {{what: string, as: string | null} | null}
 */
function signInNeed(entry) {
  const need = entry?.signIn;
  if (!need) return null;
  return { what: SIGN_IN_WHY[need.why] ?? SIGN_IN_WHY.expired, as: need.as ?? null };
}

/**
 * The accounts worth an alarm (the bar, a notice). One that never had an account is not: an unused
 * default login, or a profile added with `--no-login`, is only an alarm where new sessions start on it.
 * @param {string} account the one new sessions start on
 */
function signInAlarms(entries, account) {
  return entries.filter((entry) => {
    const need = signInNeed(entry);
    return need && (need.as || entry.name === account);
  });
}

/** A directory compared without a trailing slash, which settings often carry. */
function normaliseDir(dir) {
  const text = String(dir ?? "").trim();
  let end = text.length;
  while (end > 1 && (text[end - 1] === "/" || text[end - 1] === "\\")) end -= 1;
  return text.slice(0, end);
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

/** The readings `GET usage` gives, `{name: usage}`, put on each entry. */
function withUsage(entries, readings) {
  if (typeof readings !== "object" || !readings) return entries;
  return entries.map((entry) => {
    const usage = readings[entry.name];
    return usage === undefined ? entry : { ...entry, usage };
  });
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

/** Claude Code's own VS Code extension, whose sessions zclaude chooses the account for. */
const CLAUDE_CODE_EXTENSION = "anthropic.claude-code";

/** Whether the daemon answered that Claude Code is not installed on this machine. */
function claudeMissing(error) {
  return Boolean(error) && String(error.message).includes("`claude` command was not found");
}

module.exports = {
  AUTO,
  CLAUDE_CODE_EXTENSION,
  DEFAULT_LOGIN,
  STATES,
  accountOf,
  busyByName,
  claudeMissing,
  defaultEntry,
  inUseBy,
  profilesOf,
  selection,
  servedOn,
  signInAlarms,
  signInNeed,
  shortLabel,
  withUsage,
};
