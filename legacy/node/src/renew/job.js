// Keeping each profile's login alive.
//
// A profile you have not launched for a while goes stale twice over: its access
// token lasts hours, and the refresh token behind it carries an expiry about a
// month out. This run refreshes the first before it lapses, which is also what
// keeps the refresh lineage moving.
//
// It runs unattended, so it is deliberately timid:
//
//   - it refreshes only what is about to expire. A profile you use is refreshed
//     by Claude Code itself and this does nothing to it.
//   - it works one profile at a time, and the first dead refresh lineage ends
//     the run rather than marching through the rest.
//   - it never mints a token for a login something else is holding. A profile
//     with a session running is Claude Code's to refresh; rotating it from here
//     retires the token that session is carrying, and Claude Code answers that
//     by signing out.
//   - a Keychain that will not answer stops the run with a message instead of
//     being retried in a loop.

import { log } from "../logger.js";
import { listRegistered } from "../profiles/registry.js";
import { keepShadow } from "../profiles/shadow.js";
import { readStore, refreshLineage, storeOf } from "../credentials/lineage.js";
import { withCredentialsLock } from "../credentials/locks.js";
import { isQuarantined, readRenewState, tokenFingerprint, withoutProfile, writeRenewState } from "./state.js";

/** Refresh anything expiring inside this window; leave the rest alone. */
export const HORIZON_MS = 2 * 60 * 60 * 1000;

/**
 * Run one pass.
 * @param {{env?: NodeJS.ProcessEnv, security?: import("../credentials/keychain.js").SecurityRunner, fetchImpl?: typeof fetch, now?: number, horizonMs?: number, force?: boolean}} [options]
 */
export async function runRenewal({
  env = process.env,
  security,
  fetchImpl,
  now = Date.now(),
  horizonMs = HORIZON_MS,
  force = false,
} = {}) {
  const profiles = (await listRegistered(env)).filter((profile) => profile.provider === "anthropic");
  let state = await readRenewState(env);
  const results = [];
  let stopped = null;
  // Profiles a refresh earlier in this run has already written. Two profiles
  // can be one account, and the fan-out updates both; refreshing the second
  // would rotate a token that is already the current one.
  const done = new Set();

  for (const profile of profiles) {
    // Held across the read, the refresh and the write-back of this one profile,
    // so the router or a usage lookup cannot refresh the same login in between.
    // `records` is the registry as read above: the refresh decision inside the
    // lock reads every store again, but not the registry a second time.
    const seen = state;
    const outcome = await withCredentialsLock(
      () =>
        renewOne(profile, { env, security, fetchImpl, now, horizonMs, force, state: seen, done, records: profiles }),
      { env },
    );
    const written = outcome.written ?? [];
    for (const name of written) done.add(name);
    results.push({ profile: profile.name, ...outcome });
    state = outcome.state ?? state;
    if (outcome.stop) {
      stopped = outcome.reason;
      break;
    }
  }

  const finished = {
    ...state,
    lastRun: new Date(now).toISOString(),
    results: Object.fromEntries(
      results.map((entry) => [entry.profile, { state: entry.state_, at: new Date(now).toISOString() }]),
    ),
  };
  const rotated = results.some((entry) => entry.rotated);
  if (rotated) finished.rotates = true;
  else if (results.some((entry) => entry.state_ === "renewed")) finished.rotates ??= false;
  await writeRenewState(finished, env);
  log.info("renew", "run finished", { checked: results.length, stopped });
  return { results, stopped, rotates: finished.rotates };
}

async function renewOne(profile, { env, security, fetchImpl, now, horizonMs, force, state, done, records }) {
  if (done.has(profile.name)) return { state_: "in-step" };
  // Read under the lock (lineage.js readStore): this profile's store, both copies.
  const store = await readStore(storeOf(profile), { env, security });
  if (store.unreadable) {
    // The Keychain refused: locked, or running somewhere it cannot prompt.
    // Nothing else in this run will fare better, so stop and say so once.
    return { state_: "keychain-unreadable", detail: store.unreadable, stop: true, reason: store.unreadable };
  }
  const { blob } = store;
  if (!blob) return { state_: "no-login" };

  const fingerprint = tokenFingerprint(blob.claudeAiOauth.refreshToken);
  if (!force && isQuarantined(state, profile.name, fingerprint)) return { state_: "quarantined" };

  const expiresAt = Number(blob.claudeAiOauth.expiresAt);
  if (!force && Number.isFinite(expiresAt) && expiresAt - now > horizonMs) {
    return { state_: "fresh", expiresInMs: expiresAt - now };
  }

  // One entry point for minting a token: it decides whether this lineage is
  // ours to refresh at all, and writes the answer into every store that held
  // the old one. We are already inside the credentials lock; `known` is the
  // store just read, so it is not read a second time.
  const refreshed = await refreshLineage(fingerprint, {
    env,
    security,
    fetchImpl,
    now,
    locked: true,
    records,
    known: store,
  });
  if (refreshed.state === "not-ours") return { state_: "in-use", detail: refreshed.detail };
  if (refreshed.state === "dead") {
    const quarantined = {
      ...state.quarantined,
      [profile.name]: { fingerprint, at: new Date(now).toISOString(), detail: refreshed.detail ?? null },
    };
    log.warn("renew", "refresh lineage is dead", { profile: profile.name, detail: refreshed.detail });
    return {
      state_: "dead",
      detail: refreshed.detail,
      state: { ...state, quarantined },
      stop: true,
      reason: `"${profile.name}" needs signing in again (${refreshed.detail ?? "the refresh token was rejected"})`,
    };
  }
  if (refreshed.state !== "ok") return { state_: "unreachable", detail: refreshed.detail };

  if (refreshed.failed.length > 0) {
    // The new token exists on the server but not everywhere the old one lived.
    // Say it loudly and stop: those stores now hold a token the server has
    // retired, and a quiet failure hides a login that is about to break.
    const where = refreshed.failed.map((one) => one.store).join(", ");
    log.error("renew", "refreshed token could not be stored", { profile: profile.name, where });
    const detail = `the new token could not be stored for ${where}`;
    return { state_: "not-stored", detail, stop: true, reason: detail };
  }
  log.info("renew", "profile renewed", {
    profile: profile.name,
    rotated: refreshed.rotated,
    written: refreshed.written,
  });
  // The old refresh token is retired now: the shadow of the profile's own login follows the new one.
  await keepShadow(profile, { env, security }).catch(() => "skipped");
  // A fresh sign-in clears an old quarantine for the same profile.
  return {
    state_: "renewed",
    rotated: refreshed.rotated,
    written: refreshed.written,
    state: withoutProfile(state, profile.name),
  };
}

/** One line per profile, for `zclaude setup` and the run's own output. */
export function describeResult(entry) {
  switch (entry.state_) {
    case "fresh": {
      return `still fresh for ${(entry.expiresInMs / 3_600_000).toFixed(1)}h`;
    }
    case "renewed": {
      return entry.rotated ? "renewed (the refresh token rotated)" : "renewed";
    }
    case "no-login": {
      return "no login stored";
    }
    case "in-use": {
      return `left alone (${entry.detail})`;
    }
    case "in-step": {
      return "already renewed, with another profile on the same account";
    }
    case "quarantined": {
      return "needs signing in again; not retried";
    }
    case "dead": {
      return `the refresh token was rejected (${entry.detail ?? "invalid_grant"})`;
    }
    case "unreachable": {
      return `could not be reached (${entry.detail ?? "network"})`;
    }
    case "keychain-unreadable": {
      return `the Keychain would not answer (${entry.detail})`;
    }
    case "not-stored": {
      return `the new token could not be stored (${entry.detail})`;
    }
    default: {
      return entry.state_;
    }
  }
}
