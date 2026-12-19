// Who may mint the next token for a login, and where that token has to land.
//
// One Anthropic login is a *lineage*: an access token, and the refresh token
// that mints the next pair. Anthropic rotates the refresh token on every use
// and retires the old one at once, so a lineage has room for exactly one
// refresher; the loser of a race gets `invalid_grant`, and Claude Code answers
// that by signing out.
//
// zclaude never copies a credential from one store to another, so each lineage
// lives in exactly one config directory: the default login's, or one profile's.
// Inside that directory it can sit in two places, the Keychain item and the
// plaintext `.credentials.json` Claude Code falls back to, and Claude Code reads
// both and prefers whichever is unexpired (anthropics/claude-code#98334). Two
// rules follow:
//
//   1. zclaude refreshes a lineage only when nothing else can be holding it.
//      The default login belongs to Claude Code (the CLI, the editor extension
//      and the desktop app all read it), and so does any profile with a live
//      session, started by zclaude or not. Both are read-only here. A lock
//      cannot replace this rule: the VS Code extension refreshes on its own
//      clock without taking any (anthropics/claude-code#61923).
//   2. When zclaude does refresh, the new credential goes into every copy that
//      held the old one, Keychain and file, before anything else runs. The file
//      is only written when it already exists; creating one would put on disk a
//      secret the Keychain was keeping off it.
//
// The default login is still read here, as a guard: a login copied into a
// profile by hand shares its lineage, and refreshing
// that copy would sign the default login out.

import { readFile } from "node:fs/promises";

import { log } from "../logger.js";
import { writeTextAtomic } from "../store.js";
import { claudeCredentialService, credentialFilePath, DEFAULT_CREDENTIAL_SERVICE } from "../profiles/keychain-name.js";
import { listRegistered } from "../profiles/registry.js";
import { tokenFingerprint } from "../renew/state.js";
import { allSessions, byProfile } from "../sessions/index.js";
import { refreshCredential } from "../usage/anthropic.js";
import { configFilePath } from "./identity.js";
import { parseCredential, readCredential, writeCredential } from "./keychain.js";
import { withCredentialsLock } from "./locks.js";

/**
 * @typedef {object} Store
 * @property {"slot" | "profile"} kind
 * @property {string} name the profile's name, or "the default login"
 * @property {string} service the Keychain service holding it
 * @property {string} file the plaintext fallback beside its config directory
 * @property {object | null} blob the parsed credential, or null
 * @property {string | null} lineage fingerprint of the Keychain copy's refresh token
 * @property {string | null} fileLineage the same for the plaintext copy
 * @property {string | null} unreadable why the Keychain would not answer
 */

/** A lineage is named by its refresh token, which is what the server rotates. */
export function lineageOf(blob) {
  return tokenFingerprint(blob?.claudeAiOauth?.refreshToken);
}

/**
 * One store as it stands: its credential from each copy that answers, and why
 * the Keychain would not when it did not.
 * @param {{kind: "slot" | "profile", name: string, service: string, file: string}} store
 * @param {{env?: NodeJS.ProcessEnv, security?: import("./keychain.js").SecurityRunner}} [options]
 * @returns {Promise<Store>}
 */
export async function readStore(store, { env = process.env, security } = {}) {
  let raw = null;
  let unreadable = null;
  try {
    raw = await readCredential({ service: store.service, env, security });
  } catch (error) {
    // A Keychain that refuses looks exactly like a store that holds nothing,
    // and reading it as empty is how this decides nobody else has the lineage.
    unreadable = error.message;
  }
  const fileBlob = parseCredential(await readFile(store.file, "utf8").catch(() => null));
  const blob = parseCredential(raw);
  return { ...store, blob, unreadable, lineage: lineageOf(blob), fileLineage: lineageOf(fileBlob) };
}

/** Where an Anthropic profile's login lives, before anything is read from it. */
export function storeOf(record) {
  return {
    kind: /** @type {const} */ ("profile"),
    name: record.name,
    service: claudeCredentialService(record.dir),
    file: credentialFilePath(record.dir),
  };
}

/**
 * Every store that could hold an Anthropic credential: the default login, and one
 * per registered Anthropic profile.
 *
 * `records` spares a second read of the registry for a caller that has it, and
 * `known` a store a caller has just read itself under the lock it holds
 * (renew/job.js), in place of this read.
 * @param {{env?: NodeJS.ProcessEnv, security?: import("./keychain.js").SecurityRunner, records?: object[] | null, known?: Map<string, Store> | null}} [options]
 * @returns {Promise<Store[]>}
 */
export async function credentialStores({ env = process.env, security, records = null, known = null } = {}) {
  const registered = records ?? (await listRegistered(env));
  const places = [
    {
      kind: /** @type {const} */ ("slot"),
      name: "the default login",
      service: DEFAULT_CREDENTIAL_SERVICE,
      // The default login's directory, which CLAUDE_CONFIG_DIR does not move.
      file: credentialFilePath(configFilePath(env).replace(/\.json$/u, "")),
    },
    ...registered.filter((record) => record.provider === "anthropic").map(storeOf),
  ];
  return Promise.all(places.map((place) => known?.get(place.name) ?? readStore(place, { env, security })));
}

/** Every store holding one lineage, in either of its two copies. */
export function holdersOf(stores, lineage) {
  if (!lineage) return [];
  return stores.filter((store) => store.lineage === lineage || store.fileLineage === lineage);
}

/**
 * Profiles with a Claude Code session that refreshes their login itself, or
 * null when that could not be established.
 *
 * Null is not "none". Not knowing which profiles are live is the one reading
 * that must never let a refresh go ahead underneath one, so callers treat it as
 * "every profile is busy" rather than as an empty set. That contract is the
 * most important line in this function and nothing below weakens it.
 *
 * A routed session is filtered out, and only a routed one. It authenticates to
 * the local router with a token zclaude minted and never reads the profile's
 * OAuth credential at all, so it cannot be the refresher this is protecting.
 * Counting it would make an account look permanently busy for as long as a
 * routed session was open, and the renewal job would let its token expire
 * while politely standing back for a session that was never going to refresh
 * it. The claim is narrow on purpose: it is about a session zclaude launched
 * with ANTHROPIC_AUTH_TOKEN set, not about what Claude Code does in general.
 * @param {{env?: NodeJS.ProcessEnv, now?: number}} [options]
 * @returns {Promise<Set<string> | null>}
 */
export async function busyProfiles({ env = process.env, now = Date.now() } = {}) {
  try {
    const live = await allSessions({ env, now, reap: false });
    // The default login is never refreshed here whoever is running on it, so
    // its sessions say nothing about any profile.
    const holding = live.filter((session) => session.routed !== true && session.profile !== "claude");
    return new Set(byProfile(holding).keys());
  } catch (error) {
    log.debug("swap", "live sessions could not be read", { error });
    return null;
  }
}

/**
 * Whether zclaude may mint the next token in this lineage, and who holds it.
 * @param {string | null} lineage
 * @param {Store[]} stores
 * @param {{busy?: Set<string> | null}} [options]
 * @returns {{allowed: boolean, reason: string, holders: Store[]}}
 */
export function refreshRight(lineage, stores, { busy = null } = {}) {
  if (!lineage) return { allowed: false, reason: "there is no refresh token to spend", holders: [] };
  const holders = holdersOf(stores, lineage);
  if (holders.length === 0) return { allowed: false, reason: "no store holds this login", holders };

  if (holders.some((store) => store.kind === "slot")) {
    return {
      allowed: false,
      reason:
        "this login is also the default Claude Code login, which Claude Code and the editor extension refresh on their own clock",
      holders,
    };
  }
  if (busy === null) {
    return { allowed: false, reason: "which profiles have a session running could not be established", holders };
  }
  const live = holders.find((store) => store.kind === "profile" && busy.has(store.name));
  if (live) {
    return {
      allowed: false,
      reason: `"${live.name}" has a session running, which refreshes this login itself`,
      holders,
    };
  }
  return {
    allowed: true,
    reason:
      holders.length > 1 ? `${holders.length} stores hold it, and all of them are written` : "nothing else holds it",
    holders,
  };
}

/**
 * @typedef {object} RefreshOutcome
 * @property {"ok" | "dead" | "transient" | "not-ours"} state
 * @property {object} [blob]
 * @property {boolean} [rotated]
 * @property {string} [detail]
 * @property {string[]} written the stores now holding the new token
 * @property {Array<{store: string, detail: string}>} failed the stores left behind
 */

/**
 * Refresh once, then put the result in every store that held the old lineage.
 *
 * The fan-out is not best-effort. The moment the server answers, every copy of
 * the old refresh token is dead, so a store that cannot be written is a login
 * that will stop working, and it is named rather than logged and forgotten.
 */
/** @returns {Promise<RefreshOutcome>} */
async function refreshAndFanOut(holders, lineage, { env, security, fetchImpl, signal, now }) {
  const source = holders.find((store) => store.blob);
  if (!source) {
    return { state: "dead", detail: "no store holds this login any more", written: [], failed: [] };
  }

  const refreshed = await refreshCredential(source.blob, { fetchImpl, signal, now });
  if (refreshed.state !== "ok") return { ...refreshed, written: [], failed: [] };

  const secret = JSON.stringify(refreshed.blob);
  /** @type {string[]} */
  const written = [];
  /** @type {Array<{store: string, detail: string}>} */
  const failed = [];
  for (const store of holders) {
    try {
      if (store.lineage === lineage) await writeCredential({ service: store.service, secret, env, security });
      // Only where a file already is: creating one would put on disk a secret
      // the Keychain was keeping off it.
      if (store.fileLineage === lineage) await writeTextAtomic(store.file, `${secret}\n`);
      written.push(store.name);
    } catch (error) {
      failed.push({ store: store.name, detail: error.message });
      log.error("swap", "a store was left holding a spent token", { store: store.name, error });
    }
  }
  log.info("swap", "lineage refreshed", { rotated: refreshed.rotated, written, failed: failed.length });
  return { ...refreshed, written, failed };
}

/**
 * The one way anything in zclaude mints a token: decide whether the lineage is
 * ours to refresh, refresh it once, and write it everywhere it lives.
 *
 * `locked` is for a caller already inside the credentials lock; taking a lock
 * you hold spins until the timeout and then reports itself as somebody else's.
 *
 * `records` is a registry a caller already read, and `known` a store it read
 * itself inside the lock it holds (renew/job.js).
 *
 * @param {string | null} lineage
 * @param {{env?: NodeJS.ProcessEnv, security?: import("./keychain.js").SecurityRunner, fetchImpl?: typeof fetch, signal?: AbortSignal, now?: number, locked?: boolean, records?: object[] | null, known?: Store | null}} [options]
 * @returns {Promise<RefreshOutcome>}
 */
export function refreshLineage(
  lineage,
  {
    env = process.env,
    security,
    fetchImpl,
    signal,
    now = Date.now(),
    locked = false,
    records = null,
    known = null,
  } = {},
) {
  /** @returns {Promise<RefreshOutcome>} */
  const run = async () => {
    // Read inside the lock, not before it: the decision about who owns this
    // lineage is only worth anything if nothing can move it in between.
    const stores = await credentialStores({
      env,
      security,
      records,
      known: known ? new Map([[known.name, known]]) : null,
    });
    const busy = await busyProfiles({ env, now });
    const right = refreshRight(lineage, stores, { busy });
    if (!right.allowed) {
      log.debug("swap", "not ours to refresh", { reason: right.reason });
      return { state: "not-ours", detail: right.reason, written: [], failed: [] };
    }
    return refreshAndFanOut(right.holders, lineage, { env, security, fetchImpl, signal, now });
  };
  return locked ? run() : withCredentialsLock(run, { env });
}
