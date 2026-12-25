//! What to do after Google's reply: judged by the error's reason (the `ErrorInfo` reason, the
//! `QuotaFailure` quota ids, the `RetryInfo` delay, the status word), never by the HTTP status
//! alone, because one status carries unlike causes (a 400 can be a bad key or a bad request; a
//! 429 can be a minute's burst or the day's quota).
//!
//! One retry at most on one account, ever: the ban reports tie Google suspensions to retry
//! loops. Once bytes have gone to the client nothing is retried or handed off.
//!
//! | reply | verdict |
//! |---|---|
//! | 2xx | `Serve` |
//! | 400 `API_KEY_INVALID`, 401 | `Next`, account out for the cap |
//! | 400 `FAILED_PRECONDITION` (region, billing not enabled) | `Next`, account out for the cap |
//! | 400 other (`INVALID_ARGUMENT`, context length), 413, 422 | `Surface` |
//! | 402 prepay exhausted | `Next`, account out until the monthly credit renews, or the cap |
//! | 403 (leaked, blocked, `SERVICE_DISABLED`, `FREE_TIER_VERIFICATION_REQUIRED`, any other) | `Next`, account out for the cap |
//! | 404 model not offered | `Next`, the request's tier out for the cap |
//! | 429, quota id `PerDay` | `Next`, out until midnight Pacific |
//! | 429, quota id `PerMinute`, delay under 10 s, first try | `RetrySame` after the delay |
//! | 429, quota id `PerMinute` otherwise | `Next`, out for the delay (1 to 60 s) |
//! | 429 with no quota detail | `Next`, out for 60 s (never a retry) |
//! | 500, 502, 503, 504, no answer, first try | `RetrySame` after 1 to 2 s |
//! | the same, a second time | `Next`, account out for 60 s |
//! | any other 4xx | `Surface` |
//!
//! A quota id naming `PerModel` binds only the request's tier when the router knows it; the
//! rest bind the account.

use std::fmt::Write as _;

use serde_json::Value;

use crate::providers::pacific;
use crate::providers::{COOLDOWN_CAP_MS, Penalty, PenaltyScope, Reply, Verdict};

/// A transient failure is retried only when its wait is shorter than this.
const RETRY_UNDER_MS: u64 = 10_000;
/// How long an account that failed twice, or a 429 with no detail, sits out.
const SHORT_PENALTY_MS: u64 = 60_000;

/// What Google's error body says, as far as a verdict needs it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The status word (`RESOURCE_EXHAUSTED`, `PERMISSION_DENIED`).
    pub status: String,
    pub message: String,
    /// Every `ErrorInfo` reason.
    pub reasons: Vec<String>,
    /// Every `QuotaFailure` quota id.
    pub quotas: Vec<String>,
    /// One of them is a quota of zero: what was asked for is not in the plan.
    pub zero_quota: bool,
    pub retry_ms: Option<u64>,
}

/// `"26s"`, `"0.5s"`, `"1.234567s"` as milliseconds.
fn delay_ms(text: &str) -> Option<u64> {
    let seconds: f64 = text.trim().strip_suffix('s')?.parse().ok()?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (seconds.is_finite() && seconds >= 0.0).then(|| (seconds * 1000.0).ceil() as u64)
}

impl Facts {
    #[must_use]
    pub fn of(body: Option<&[u8]>) -> Self {
        let parsed = body.and_then(|b| serde_json::from_slice::<Value>(b).ok());
        let error = parsed
            .as_ref()
            .and_then(|p| p.get("error"))
            .unwrap_or(&Value::Null);
        let text = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let mut facts = Self {
            status: text(error, "status"),
            message: text(error, "message"),
            ..Self::default()
        };
        for detail in error
            .get("details")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let kind = text(detail, "@type");
            if kind.ends_with("ErrorInfo") {
                facts.reasons.push(text(detail, "reason"));
            } else if kind.ends_with("QuotaFailure") {
                for violation in detail
                    .get("violations")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice)
                {
                    let id = text(violation, "quotaId");
                    let value = violation.get("quotaValue");
                    facts.zero_quota |= value.is_some_and(|v| v == "0" || v == 0);
                    if !id.is_empty() {
                        facts.quotas.push(id);
                    }
                }
            } else if kind.ends_with("RetryInfo") {
                facts.retry_ms = delay_ms(&text(detail, "retryDelay"));
            }
        }
        facts
    }

    fn reason(&self, wanted: &str) -> bool {
        self.reasons.iter().any(|r| r == wanted)
    }

    fn quota(&self, word: &str) -> bool {
        self.quotas.iter().any(|q| q.contains(word))
    }

    /// The quota ids name the free tier (a `-FreeTier` suffix): the first 429 confirms what
    /// the owner declared at `account add`.
    #[must_use]
    pub fn free_tier(&self) -> bool {
        self.quota("FreeTier")
    }

    /// What Google said, on one line, for a reason.
    #[must_use]
    pub fn describe(&self, status: u16) -> String {
        let mut text = format!("answered {status}");
        if !self.status.is_empty() {
            text.push(' ');
            text.push_str(&self.status);
        }
        if let Some(reason) = self.reasons.first().filter(|r| !r.is_empty()) {
            let _ = write!(text, " [{reason}]");
        }
        if !self.message.is_empty() {
            let cut: String = self.message.chars().take(120).collect();
            let _ = write!(text, ": {cut}");
        }
        text
    }
}

fn next(penalty: Penalty, why: String) -> Verdict {
    Verdict::Next {
        penalty: Some(penalty),
        why,
    }
}

fn out(scope: PenaltyScope, for_ms: u64, why: &str) -> Penalty {
    Penalty {
        scope,
        for_ms: Some(for_ms),
        why: why.to_owned(),
    }
}

/// The account is unusable until the owner acts: out for the cap (the poller and the next
/// request find it again after).
fn blocked(facts: &Facts, status: u16, what: &str) -> Verdict {
    let why = format!("{what} ({})", facts.describe(status));
    next(out(PenaltyScope::Account, COOLDOWN_CAP_MS, &why), why)
}

/// How long until a monthly credit renews, or the cap if that is sooner.
fn until_credit_renews_ms(now_ms: f64) -> u64 {
    #[allow(clippy::cast_possible_truncation)]
    let now = now_ms as i64;
    pacific::next_month_start_ms(now)
        .map(|at| at - now)
        .and_then(|ms| u64::try_from(ms).ok())
        .map_or(COOLDOWN_CAP_MS, |ms| ms.min(COOLDOWN_CAP_MS))
}

fn until_midnight_ms(now_ms: f64) -> u64 {
    #[allow(clippy::cast_possible_truncation)]
    let now = now_ms as i64;
    pacific::next_midnight_ms(now)
        .map(|at| at - now)
        .and_then(|ms| u64::try_from(ms).ok())
        .map_or(COOLDOWN_CAP_MS, |ms| ms.max(1))
}

fn throttled(reply: &Reply<'_>, facts: &Facts) -> Verdict {
    let scope = match reply.tier {
        Some(tier) if facts.quota("PerModel") => PenaltyScope::Tiers(vec![tier]),
        _ => PenaltyScope::Account,
    };
    let tier_note = if facts.free_tier() {
        " (free tier)"
    } else {
        ""
    };
    if facts.quota("PerDay") {
        let why = format!("its daily quota is spent{tier_note}, until midnight Pacific");
        return next(
            out(scope, until_midnight_ms(reply.now_ms), &why),
            format!("{why} ({})", facts.describe(429)),
        );
    }
    if facts.quota("PerMinute") {
        if let Some(wait) = facts.retry_ms.filter(|w| *w < RETRY_UNDER_MS)
            && reply.attempts < 1
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let jitter = (reply.jitter.clamp(0.0, 1.0) * 250.0) as u64;
            return Verdict::RetrySame {
                after_ms: wait + jitter,
            };
        }
        let wait = facts
            .retry_ms
            .unwrap_or(SHORT_PENALTY_MS)
            .clamp(1_000, SHORT_PENALTY_MS);
        let why = format!("its per-minute quota is spent{tier_note}");
        return next(
            out(scope, wait, &why),
            format!("{why} ({})", facts.describe(429)),
        );
    }
    // No quota to name: a content or identity filter looks like this. Move on, once.
    let why = format!("throttled with no quota named ({})", facts.describe(429));
    next(out(PenaltyScope::Account, SHORT_PENALTY_MS, &why), why)
}

fn transient(reply: &Reply<'_>, facts: &Facts) -> Verdict {
    if reply.attempts < 1 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let jitter = (reply.jitter.clamp(0.0, 1.0) * 1000.0) as u64;
        return Verdict::RetrySame {
            after_ms: 1_000 + jitter,
        };
    }
    let why = reply.error.map_or_else(
        || format!("failed twice ({})", facts.describe(reply.status)),
        |error| format!("could not be reached twice ({error})"),
    );
    next(out(PenaltyScope::Account, SHORT_PENALTY_MS, &why), why)
}

/// What to do after a reply.
#[must_use]
pub fn classify(reply: &Reply<'_>) -> Verdict {
    if reply.streamed {
        // Bytes are with the client: an answer is served, a failure is shown as it is.
        return if reply.error.is_none() && (200..300).contains(&reply.status) {
            Verdict::Serve
        } else {
            Verdict::Surface
        };
    }
    let facts = Facts::of(reply.body);
    if reply.error.is_some() || reply.status == 0 {
        return transient(reply, &facts);
    }
    match reply.status {
        200..=299 => Verdict::Serve,
        400 if facts.reason("API_KEY_INVALID") => blocked(&facts, 400, "Google rejected the key"),
        400 if facts.status == "FAILED_PRECONDITION" => blocked(
            &facts,
            400,
            "the account cannot use the Gemini API as it is set up",
        ),
        401 => blocked(&facts, 401, "Google does not accept the key"),
        402 => {
            let why = format!("its prepaid balance is spent ({})", facts.describe(402));
            next(
                out(
                    PenaltyScope::Account,
                    until_credit_renews_ms(reply.now_ms),
                    &why,
                ),
                why,
            )
        }
        403 => {
            let what = if facts.message.to_lowercase().contains("leaked") {
                "Google reports the key leaked"
            } else if facts.reason("SERVICE_DISABLED") {
                "the Generative Language API is disabled for its project"
            } else if facts.reason("FREE_TIER_VERIFICATION_REQUIRED") {
                "the free tier needs verification"
            } else if facts.reasons.iter().any(|r| r.contains("BLOCKED")) {
                "the key is blocked"
            } else {
                "Google refused the key's access"
            };
            blocked(&facts, 403, what)
        }
        404 => {
            let why = format!("does not offer that model ({})", facts.describe(404));
            match reply.tier {
                Some(tier) => next(
                    out(PenaltyScope::Tiers(vec![tier]), COOLDOWN_CAP_MS, &why),
                    why,
                ),
                None => Verdict::Next { penalty: None, why },
            }
        }
        429 => throttled(reply, &facts),
        500 | 502 | 503 | 504 => transient(reply, &facts),
        status if status >= 500 => {
            let why = format!("failed ({})", facts.describe(status));
            next(out(PenaltyScope::Account, SHORT_PENALTY_MS, &why), why)
        }
        _ => Verdict::Surface,
    }
}
