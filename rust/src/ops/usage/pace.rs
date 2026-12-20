//! How often zclaude may ask a provider how much quota is left, and which
//! process asks (Node's usage/pace.js). Every rule is held machine-wide in the
//! shared cache file, set well inside anything the endpoint answered 200 to:
//! one lookup per account at a time (a claim), an account polled at most every
//! [`POLL_MS`], a failed lookup not retried for [`RETRY_MS`], and one token
//! bucket per endpoint that no burst of callers can exceed, `--force` included.

use crate::model::js;
use crate::model::usage::UsageCache;
use serde_json::{Value, json};

/// An account's numbers are polled at most this often.
pub const POLL_MS: f64 = 5.0 * 60_000.0;
/// After a lookup that failed without a Retry-After, the wait before trying that account again.
pub const RETRY_MS: f64 = 60_000.0;
/// How long a claim stands: the lookup's timeout plus room.
pub const CLAIM_MS: f64 = 15_000.0;
/// Each endpoint's machine-wide budget: one look at every account of a full machine at once.
const BUCKET_CAPACITY: f64 = 8.0;
const BUCKET_REFILL_MS: f64 = 20_000.0;

/// `Number(entry[field]) || 0`.
pub(crate) fn number_field(entry: Option<&Value>, field: &str) -> f64 {
    entry
        .and_then(|e| e.get(field))
        .and_then(js::number)
        .filter(|n| !n.is_nan())
        .unwrap_or(0.0)
}

/// The bucket as it stands at `now`, refilled for the time since it was last spent.
fn tokens_at(stored: Option<&Value>, now: f64) -> f64 {
    let read = |f: &str| {
        stored
            .and_then(|s| s.get(f))
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
    };
    match (read("tokens"), read("at")) {
        (Some(tokens), Some(at)) => {
            (tokens + (now - at).max(0.0) / BUCKET_REFILL_MS).min(BUCKET_CAPACITY)
        }
        _ => BUCKET_CAPACITY,
    }
}

/// Whether this process may look `key` up now; `Err` says why not.
pub fn may_look_up(
    cache: &UsageCache,
    key: &str,
    endpoint: &str,
    now: f64,
    force: bool,
) -> Result<(), &'static str> {
    let entry = cache.accounts.get(key);
    let claim = cache.claims.get(key);
    if number_field(claim, "until") > now {
        return Err("another zclaude is reading it now");
    }
    let backoff = cache.backoff_until.max(number_field(entry, "backoffUntil"));
    if backoff > now {
        return Err("the endpoint asked for a pause");
    }
    if !force {
        let fetched_at = number_field(entry, "fetchedAt");
        if fetched_at > 0.0 && now - fetched_at < POLL_MS {
            return Err("read recently");
        }
        // A lookup since the last good reading that is younger than RETRY_MS failed.
        let tried = number_field(claim, "at");
        if tried > fetched_at && now - tried < RETRY_MS {
            return Err("the last attempt failed");
        }
    }
    if tokens_at(cache.buckets.get(endpoint), now) < 1.0 {
        return Err("the machine's request budget is spent");
    }
    Ok(())
}

/// The cache with this lookup claimed: the bucket spent, and the claim (until
/// when it stands, and when it was made) filed under the account.
pub fn claim(cache: &mut UsageCache, key: &str, endpoint: &str, now: f64) {
    let tokens = tokens_at(cache.buckets.get(endpoint), now) - 1.0;
    cache.buckets.insert(
        endpoint.to_owned(),
        json!({ "tokens": js::number_value(tokens), "at": js::number_value(now) }),
    );
    cache.claims.insert(
        key.to_owned(),
        json!({ "until": js::number_value(now + CLAIM_MS), "at": js::number_value(now) }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_with(entry: Value) -> UsageCache {
        let mut cache = UsageCache::default();
        cache.accounts.insert("k".into(), entry);
        cache
    }

    #[test]
    fn a_fresh_reading_holds_a_routine_lookup_but_not_a_forced_one() {
        let cache = cache_with(json!({"fetchedAt": 1_000_000}));
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 1_100_000.0, false),
            Err("read recently")
        );
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 1_100_000.0, true),
            Ok(())
        );
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 1_000_000.0 + POLL_MS, false),
            Ok(())
        );
    }

    #[test]
    fn a_standing_claim_and_a_backoff_hold_even_a_forced_lookup() {
        let mut cache = cache_with(json!({"backoffUntil": 5000}));
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 1000.0, true),
            Err("the endpoint asked for a pause")
        );
        cache.accounts.clear();
        claim(&mut cache, "k", "anthropic", 1000.0);
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 2000.0, true),
            Err("another zclaude is reading it now")
        );
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 1000.0 + CLAIM_MS, true),
            Ok(())
        );
    }

    #[test]
    fn a_failed_attempt_is_not_retried_for_a_minute() {
        let mut cache = cache_with(json!({"fetchedAt": 0}));
        cache
            .claims
            .insert("k".into(), json!({"until": 0, "at": 10_000}));
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 20_000.0, false),
            Err("the last attempt failed")
        );
        assert_eq!(
            may_look_up(&cache, "k", "anthropic", 10_000.0 + RETRY_MS, false),
            Ok(())
        );
    }

    #[test]
    fn the_bucket_runs_dry_after_eight_claims_and_refills_over_time() {
        let mut cache = UsageCache::default();
        for n in 0..8 {
            let key = format!("k{n}");
            assert_eq!(
                may_look_up(&cache, &key, "anthropic", 0.0, true),
                Ok(()),
                "{n}"
            );
            claim(&mut cache, &key, "anthropic", 0.0);
        }
        assert_eq!(
            may_look_up(&cache, "k9", "anthropic", 0.0, true),
            Err("the machine's request budget is spent")
        );
        assert_eq!(
            may_look_up(&cache, "k9", "anthropic", BUCKET_REFILL_MS, true),
            Ok(())
        );
        assert_eq!(
            may_look_up(&cache, "k9", "zai", 0.0, true),
            Ok(()),
            "each endpoint has its own bucket"
        );
    }
}
