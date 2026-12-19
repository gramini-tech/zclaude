// Every Anthropic profile, with what ranking needs to know about it.
//
// `rank.js` is a pure function of this snapshot. Five sources feed it, none of
// which knows about the others: the registry says which profiles exist, the
// usage cache how full each is, the identity block which account and
// organisation, the credential how large the plan is, and the session records
// who is already working on it. A reading that failed is carried as a state,
// never as an empty account.

import { byAccount, liveSessions } from "../sessions/index.js";
import { listRegistered } from "../profiles/registry.js";
import { claudeCredentialService } from "../profiles/keychain-name.js";
import { isQuarantined, readRenewState, tokenFingerprint } from "../renew/state.js";
import { accountKey, configFileIn, describeIdentity, readIdentityBlock } from "../credentials/identity.js";
import { describeCredential, parseCredential, readCredential } from "../credentials/keychain.js";
import { usageForAll } from "../usage/index.js";

/**
 * Plan sizes relative to Claude Pro, keyed by the tier the credential reports.
 * An unknown tier weighs 1, the smallest there is: over-estimating a seat sends
 * long work to a small account, under-estimating only costs spread.
 */
const PLAN_WEIGHTS = Object.freeze({
  default_claude_pro: 1,
  default_claude_max_5x: 5,
  default_claude_max_20x: 20,
  default_team: 1.25,
  default_team_premium: 6.25,
});

function weightOf(credential, identity) {
  for (const name of [credential?.rateLimitTier, identity?.tier]) {
    const weight = typeof name === "string" ? PLAN_WEIGHTS[name] : undefined;
    if (weight !== undefined) return { weight, tier: name, known: true };
  }
  // `subscriptionType` cannot tell a 5x seat from a 20x one, so it is a floor.
  const fallback = { pro: 1, max: 5, team: 1.25, enterprise: 1.25 }[credential?.subscriptionType];
  return { weight: fallback ?? 1, tier: credential?.rateLimitTier ?? identity?.tier ?? null, known: false };
}

async function describeProfile(record, { env, security, renewState }) {
  const identity = describeIdentity(await readIdentityBlock(configFileIn(record.dir)));
  if (record.provider !== "anthropic") return { identity, credential: null, quarantined: false };
  const service = claudeCredentialService(record.dir);
  const blob = parseCredential(await readCredential({ service, env, security }).catch(() => null));
  const credential = blob ? describeCredential(blob) : null;
  const fingerprint = tokenFingerprint(blob?.claudeAiOauth?.refreshToken);
  return { identity, credential, quarantined: isQuarantined(renewState, record.name, fingerprint) };
}

/**
 * The whole picture, ready for `rank`.
 *
 * @param {{env?: NodeJS.ProcessEnv, security?: object, fetchImpl?: typeof fetch, now?: number, force?: boolean}} [options]
 * @returns {Promise<{accounts: object[], sessions: Map<string, object>}>}
 */
export async function inventory({ env = process.env, security, fetchImpl, now = Date.now(), force = false } = {}) {
  const records = (await listRegistered(env)).filter((record) => record.provider === "anthropic");
  const renewState = await readRenewState(env);
  const described = await Promise.all(
    records.map(async (record) => ({ record, ...(await describeProfile(record, { env, security, renewState })) })),
  );
  const usage = await usageForAll(
    described.map(({ record }) => ({ name: record.name, provider: record.provider, dir: record.dir })),
    { env, fetchImpl, now, security, force },
  );
  const sessions = await liveSessions({ env, now })
    .then(byAccount)
    .catch(() => new Map());
  return { accounts: described.map((one) => accountFrom(one, { usage, sessions })), sessions };
}

/** The four identity fields, or nulls for a profile never signed in. */
function whoIs(identity) {
  return {
    accountUuid: identity?.accountUuid ?? null,
    organizationUuid: identity?.organizationUuid ?? null,
    email: identity?.email ?? null,
    organization: identity?.organization ?? null,
  };
}

function accountFrom({ record, identity, credential, quarantined }, { usage, sessions }) {
  const own = usage[record.name] ?? null;
  const { weight, tier, known } = weightOf(credential, identity);
  return {
    name: record.name,
    provider: record.provider,
    ...whoIs(identity),
    weight,
    tier,
    tierKnown: known,
    refreshExpired: credential?.refreshExpired === true,
    quarantined,
    state: own?.state ?? "unknown",
    windows: own ? { fiveHour: own.fiveHour, weekly: own.weekly, scoped: own.scoped ?? [] } : null,
    credits: own?.credits ?? null,
    sessions: sessions.get(accountKey(identity) ?? "")?.total ?? 0,
    detail: own?.detail ?? null,
  };
}
