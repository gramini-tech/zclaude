//! What to do about an upstream that did not simply answer (Node's router/retry.js): a pure
//! function of a reply. The distinction that earns its keep is between two kinds of 429: a
//! quota 429 (this account's window is spent: another account) and a burst 429 (too many
//! requests this minute: wait a moment on the same account, so its warm prompt cache is not
//! thrown away).

use super::quota::{
    FIVE_HOUR, FIVE_HOUR_STATUS, RESET, STATUS, WEEKLY, WEEKLY_STATUS, header, reset_seconds,
    spent, utilization,
};
use crate::providers::wire::retry_after_ms;
use crate::providers::{Penalty, PenaltyScope, Reply, Verdict};

/// Statuses worth one retry against the same account before moving on.
const TRANSIENT: [u16; 5] = [500, 502, 503, 504, 529];

/// What sits out after a quota refusal: the whole account, or only the request's tier on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Account,
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Throttle {
    Quota {
        why: String,
        scope: Scope,
    },
    /// Too many requests this minute: pace on the same account.
    Burst,
}

/// Node's `classifyThrottle`: quota or burst, strongest signal first.
fn classify_throttle(reply: &Reply<'_>, body: &str) -> Throttle {
    let headers = reply.headers;
    let threshold_ms = reply.burst.quota_threshold_ms;
    let quota = |why: String| Throttle::Quota {
        why,
        scope: if general_windows_open(headers) {
            Scope::Model
        } else {
            Scope::Account
        },
    };
    let status = header(headers, STATUS);
    if spent(status) {
        return quota(status.unwrap_or_default().to_owned());
    }
    if spent(header(headers, FIVE_HOUR_STATUS)) {
        return quota("the five-hour window is finished".into());
    }
    if spent(header(headers, WEEKLY_STATUS)) {
        return quota("the weekly window is finished".into());
    }
    let five = utilization(headers, FIVE_HOUR);
    let week = utilization(headers, WEEKLY);
    if five.is_some_and(|v| v >= 100.0) {
        return quota("the five-hour window is spent".into());
    }
    if week.is_some_and(|v| v >= 100.0) {
        return quota("the weekly window is spent".into());
    }
    let wait = retry_after_ms(headers, reply.now_ms);
    #[allow(clippy::cast_precision_loss)]
    let seconds = |ms: u64| (ms as f64 / 1000.0).round();
    #[allow(clippy::cast_precision_loss)]
    if let Some(ms) = wait.filter(|ms| *ms as f64 > threshold_ms) {
        return quota(format!("retry-after is {}s", seconds(ms)));
    }
    let lower = body.to_lowercase();
    if lower.contains("usage limit") || lower.contains("quota") || lower.contains("resets at") {
        return quota("the body names a limit".into());
    }
    // A named wait, a window with room, or nothing at all: pacing is the cheaper guess.
    Throttle::Burst
}

/// Both general windows report room: what ran out is a limit of the model's own.
fn general_windows_open(headers: &http::HeaderMap) -> bool {
    let (Some(five), Some(week)) = (
        utilization(headers, FIVE_HOUR),
        utilization(headers, WEEKLY),
    ) else {
        return false;
    };
    if spent(header(headers, FIVE_HOUR_STATUS)) || spent(header(headers, WEEKLY_STATUS)) {
        return false;
    }
    five < 100.0 && week < 100.0
}

fn next(why: impl Into<String>) -> Verdict {
    Verdict::Next {
        penalty: None,
        why: why.into(),
    }
}

fn sits_out(scope: PenaltyScope, for_ms: Option<u64>, why: String) -> Verdict {
    Verdict::Next {
        penalty: Some(Penalty {
            scope,
            for_ms,
            why: why.clone(),
        }),
        why,
    }
}

/// Node's `classifyFailure`, with a refused token (401) answered by [`Verdict::Reauth`]: the
/// login may have been renewed under the request, so it is read afresh once before the
/// account is given up.
#[must_use]
pub fn classify(reply: &Reply<'_>) -> Verdict {
    let first = reply.attempts < 1;
    if let Some(error) = reply.error {
        let why = format!("could not be reached ({error})");
        return if first {
            Verdict::RetrySame { after_ms: 250 }
        } else {
            next(why)
        };
    }
    let status = reply.status;
    if (200..300).contains(&status) {
        return Verdict::Serve;
    }
    if status == 401 {
        return Verdict::Reauth;
    }
    if status == 403 {
        return if first {
            Verdict::RetrySame { after_ms: 0 }
        } else {
            sits_out(
                PenaltyScope::Account,
                Some(600_000),
                "the upstream refused the token twice".into(),
            )
        };
    }
    if status == 429 {
        return throttled(reply);
    }
    if TRANSIENT.contains(&status) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return if first {
            Verdict::RetrySame {
                after_ms: 250 + (reply.jitter * 500.0).round() as u64,
            }
        } else {
            next(format!("upstream returned {status}"))
        };
    }
    Verdict::Surface
}

/// A 429: quota (move on, the account or the tier sits out) or burst (pace on the same login).
fn throttled(reply: &Reply<'_>) -> Verdict {
    let headers = reply.headers;
    let now = reply.now_ms;
    let body = String::from_utf8_lossy(reply.body.unwrap_or_default());
    match classify_throttle(reply, &body) {
        Throttle::Quota {
            why,
            scope: Scope::Model,
        } => {
            let why = format!(
                "this model's own limit is spent ({why}); the account still takes other models"
            );
            let scope = reply.tier.map_or(PenaltyScope::Account, |tier| {
                PenaltyScope::Tiers(vec![tier])
            });
            sits_out(scope, retry_after_ms(headers, now), why)
        }
        Throttle::Quota {
            why,
            scope: Scope::Account,
        } => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let until = reset_seconds(headers, RESET).map_or_else(
                || retry_after_ms(headers, now),
                |reset| Some((reset * 1000.0 - now).max(0.0) as u64),
            );
            sits_out(
                PenaltyScope::Account,
                Some(until.unwrap_or(300_000)),
                format!("quota exhausted: {why}"),
            )
        }
        Throttle::Burst => {
            if reply.attempts < reply.burst.max_attempts {
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                let wait = (retry_after_ms(headers, now).unwrap_or(1000) as f64)
                    .min(reply.burst.max_wait_ms) as u64;
                return Verdict::RetrySame { after_ms: wait };
            }
            sits_out(
                PenaltyScope::Account,
                Some(60_000),
                "still throttled after pacing".into(),
            )
        }
    }
}
