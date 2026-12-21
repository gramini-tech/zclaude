// How often zclaude may ask a provider how much quota is left, and which
// process asks.
//
// Every process on the machine reads usage: the router every 30 seconds, the
// editor's status bar on every focus, `account list --usage`, the launch menu.
// Each used to fetch any account whose cached numbers were a minute old, and
// two processes looking at once both fetched, because the cache lock covered
// the write and not the lookup. On 19 Dec 2026 that was 50 answers of 429 to
// 19 of 200 from Anthropic's usage endpoint. The endpoint's limit is not
// published; it answers per login, and Claude Code's own `/usage` spends the
// same budget. So the rules here are set well inside anything that answered
// 200, and every one is held machine-wide in the shared cache file:
//
//   - one lookup per account at a time: a process claims it under the lock
//     first, and the others serve the cache while the claim stands
//   - an account is polled at most every POLL_MS. Accounts the router is
//     serving stay fresher than that for free: every response carries the
//     quota headers, which are filed as a reading (usage/index.js)
//   - a lookup that failed is not retried for RETRY_MS, and a 429's own
//     Retry-After holds as before
//   - each provider's endpoint has one machine-wide token bucket, so no burst
//     of callers (or of accounts) can exceed it, `--force` included

/** An account's numbers are polled at most this often. Five minutes: a 5-hour window moves a few percent in that. */
export const POLL_MS = 5 * 60_000;
/** After a lookup that failed without a Retry-After (offline, a 5xx), the wait before trying that account again. */
export const RETRY_MS = 60_000;
/** How long a claim stands: the lookup's 6 s timeout plus a token refresh, with room. */
export const CLAIM_MS = 15_000;
/**
 * Each endpoint's machine-wide budget. Eight covers one look at every account
 * on a full machine (seven logins and the default today) at once; one more
 * every twenty seconds is three a minute sustained, against the ~1.6 a minute
 * that polling eight accounts every five minutes needs.
 */
export const BUCKET = Object.freeze({ capacity: 8, refillMs: 20_000 });

/**
 * The bucket as it stands at `now`, refilled for the time since it was last spent.
 * @param {{tokens?: number, at?: number} | undefined} stored
 * @param {number} now
 */
export function bucketAt(stored, now) {
  if (!stored || !Number.isFinite(stored.tokens) || !Number.isFinite(stored.at)) {
    return { tokens: BUCKET.capacity, at: now };
  }
  const refilled = stored.tokens + Math.max(0, now - stored.at) / BUCKET.refillMs;
  return { tokens: Math.min(BUCKET.capacity, refilled), at: now };
}

/**
 * Whether this process may look `key` up now, and if not, why. Pure. Claims
 * live in their own map, beside the accounts' numbers and never inside them.
 * @param {{accounts: Record<string, object>, claims?: Record<string, {until?: number, at?: number}>, buckets?: Record<string, object>, backoffUntil?: number}} cache
 * @param {string} key the account's cache key
 * @param {string} endpoint "anthropic" or "zai"
 * @param {{now: number, force?: boolean}} options
 * @returns {{ok: boolean, why: string | null}}
 */
export function mayLookUp(cache, key, endpoint, { now, force = false }) {
  const entry = cache.accounts[key] ?? {};
  const claim = cache.claims?.[key] ?? {};
  const why = holdReason({ cache, entry, claim, now }) ?? (force ? null : pollReason({ entry, claim, now }));
  if (why) return { ok: false, why };
  if (bucketAt(cache.buckets?.[endpoint], now).tokens < 1) {
    return { ok: false, why: "the machine's request budget is spent" };
  }
  return { ok: true, why: null };
}

/** What holds a lookup whatever the caller asks: a claim standing, or the endpoint's own pause. */
function holdReason({ cache, entry, claim, now }) {
  if ((Number(claim.until) || 0) > now) return "another zclaude is reading it now";
  const backoff = Math.max(Number(cache.backoffUntil) || 0, Number(entry.backoffUntil) || 0);
  return backoff > now ? "the endpoint asked for a pause" : null;
}

/** What holds a routine lookup, which `--force` skips: a fresh reading, or a recent failed attempt. */
function pollReason({ entry, claim, now }) {
  const fetchedAt = Number(entry.fetchedAt) || 0;
  if (fetchedAt > 0 && now - fetchedAt < POLL_MS) return "read recently";
  // A lookup since the last good reading that is younger than RETRY_MS failed
  // (a success would have made the reading fresh, above).
  const tried = Number(claim.at) || 0;
  return tried > fetchedAt && now - tried < RETRY_MS ? "the last attempt failed" : null;
}

/**
 * The cache with this lookup claimed: the bucket spent, and the claim (until
 * when it stands, and when it was made) filed under the account. Pure.
 * @param {object} cache
 * @param {string} key
 * @param {string} endpoint
 * @param {number} now
 */
export function claimed(cache, key, endpoint, now) {
  const bucket = bucketAt(cache.buckets?.[endpoint], now);
  return {
    ...cache,
    buckets: { ...cache.buckets, [endpoint]: { tokens: bucket.tokens - 1, at: now } },
    claims: { ...cache.claims, [key]: { until: now + CLAIM_MS, at: now } },
  };
}
