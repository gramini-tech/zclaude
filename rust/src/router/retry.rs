//! What to do about an upstream that did not simply answer (Node's
//! router/retry.js, port spec 2.5): a pure function of a status, headers and
//! a body. The distinction that earns its keep is between two kinds of 429: a
//! quota 429 (this account's window is spent: another account) and a burst
//! 429 (too many requests this minute: wait a moment on the same account, so
//! its warm prompt cache is not thrown away).

use crate::model::js;
use crate::model::usage::{Observed, ObservedWindow};
use http::HeaderMap;

pub const FIVE_HOUR: &str = "anthropic-ratelimit-unified-5h-utilization";
pub const WEEKLY: &str = "anthropic-ratelimit-unified-7d-utilization";
pub const RESET: &str = "anthropic-ratelimit-unified-5h-reset";
pub const WEEKLY_RESET: &str = "anthropic-ratelimit-unified-7d-reset";
pub const STATUS: &str = "anthropic-ratelimit-unified-status";
pub const FIVE_HOUR_STATUS: &str = "anthropic-ratelimit-unified-5h-status";
pub const WEEKLY_STATUS: &str = "anthropic-ratelimit-unified-7d-status";

/// Statuses worth one retry against the same account before moving on.
const TRANSIENT: [u16; 5] = [500, 502, 503, 504, 529];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Serve,
    RetrySame,
    NextTarget,
    Surface,
}

/// What sits out after a quota refusal: the whole account, or only this class on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Account,
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: Action,
    pub wait_ms: u64,
    pub penalise: bool,
    /// `None`: until the refusing window resets, when the selector knows it.
    pub penalty_ms: Option<u64>,
    pub scope: Option<Scope>,
    pub why: String,
}

impl Decision {
    fn new(action: Action, why: impl Into<String>) -> Self {
        Self {
            action,
            wait_ms: 0,
            penalise: false,
            penalty_ms: None,
            scope: None,
            why: why.into(),
        }
    }
}

/// The router's burst settings (`router.json` `burst`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Burst {
    pub max_attempts: u64,
    pub max_wait_ms: f64,
    pub quota_threshold_ms: f64,
}

impl Default for Burst {
    fn default() -> Self {
        Self {
            max_attempts: 2,
            max_wait_ms: 10_000.0,
            quota_threshold_ms: 60_000.0,
        }
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// A numeric header, or `None` when it was not sent (Node's `numeric`: never `Number(null)`'s 0).
fn numeric(headers: &HeaderMap, name: &str) -> Option<f64> {
    let raw = header(headers, name)?.trim();
    if raw.is_empty() {
        return None;
    }
    js::number(&serde_json::Value::String(raw.to_owned())).filter(|n| n.is_finite())
}

/// The utilization as a percentage: the header is a 0-1 fraction (exactly 1 is full);
/// above 1 it is taken as a percentage already.
fn utilization(headers: &HeaderMap, name: &str) -> Option<f64> {
    numeric(headers, name).map(|v| if v <= 1.0 { v * 100.0 } else { v })
}

/// A reset header as epoch seconds, or `None` when not sent or not positive.
fn reset_seconds(headers: &HeaderMap, name: &str) -> Option<f64> {
    numeric(headers, name).filter(|v| *v > 0.0)
}

/// `retry-after` in milliseconds: seconds, or an HTTP date (Node's `retryAfterMs`).
#[must_use]
pub fn retry_after_ms(headers: &HeaderMap, now_ms: f64) -> Option<u64> {
    let raw = header(headers, "retry-after").filter(|r| !r.is_empty())?;
    if let Some(seconds) = js::number(&serde_json::Value::String(raw.trim().to_owned()))
        .filter(|s| s.is_finite() && *s >= 0.0)
    {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return Some((seconds * 1000.0).round() as u64);
    }
    let at = httpdate::parse_http_date(raw).ok()?;
    let at_ms = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    Some((at_ms as f64 - now_ms).max(0.0) as u64)
}

fn spent(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.to_ascii_lowercase();
        v.contains("reject") || v.contains("exhaust") || v.contains("exceed")
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Throttle {
    Quota { why: String, scope: Scope },
    Burst { why: String },
}

/// Node's `classifyThrottle`: quota or burst, strongest signal first.
fn classify_throttle(headers: &HeaderMap, body: &str, threshold_ms: f64, now_ms: f64) -> Throttle {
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
    let wait = retry_after_ms(headers, now_ms);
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
    if let Some(ms) = wait {
        return Throttle::Burst {
            why: format!("retry-after is {}s", seconds(ms)),
        };
    }
    if five.is_some_and(|v| v < 95.0) {
        return Throttle::Burst {
            why: "the window still has room".into(),
        };
    }
    Throttle::Burst {
        why: "nothing said which, and pacing is the cheaper guess".into(),
    }
}

/// Both general windows report room: what ran out is a limit of the model's own.
fn general_windows_open(headers: &HeaderMap) -> bool {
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

/// One upstream outcome, as `classify_failure` reads it.
pub struct Outcome<'a> {
    pub status: u16,
    pub headers: &'a HeaderMap,
    pub body: &'a str,
    /// A transport failure (connect, reset, timeout): no status at all.
    pub error: Option<&'a str>,
    pub same_target_attempts: u64,
    pub burst: Burst,
    pub now_ms: f64,
}

/// Node's `classifyFailure`. `jitter` stands for `Math.random()` (0 to 1).
#[must_use]
pub fn classify_failure(outcome: &Outcome<'_>, jitter: impl FnOnce() -> f64) -> Decision {
    let first = outcome.same_target_attempts < 1;
    if let Some(error) = outcome.error {
        let why = format!("could not be reached ({error})");
        return if first {
            Decision {
                wait_ms: 250,
                ..Decision::new(Action::RetrySame, why)
            }
        } else {
            Decision::new(Action::NextTarget, why)
        };
    }
    let status = outcome.status;
    if (200..300).contains(&status) {
        return Decision::new(Action::Serve, "answered");
    }
    if status == 401 || status == 403 {
        return if first {
            Decision::new(
                Action::RetrySame,
                "the upstream refused the token; re-reading it once",
            )
        } else {
            Decision {
                penalise: true,
                penalty_ms: Some(600_000),
                ..Decision::new(Action::NextTarget, "the upstream refused the token twice")
            }
        };
    }
    if status == 429 {
        return throttled(outcome);
    }
    if TRANSIENT.contains(&status) {
        let why = format!("upstream returned {status}");
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return if first {
            Decision {
                wait_ms: 250 + (jitter() * 500.0).round() as u64,
                ..Decision::new(Action::RetrySame, why)
            }
        } else {
            Decision::new(Action::NextTarget, why)
        };
    }
    Decision::new(Action::Surface, format!("upstream returned {status}"))
}

/// A 429: quota (move on, the account or the class sits out) or burst (pace on the same login).
fn throttled(outcome: &Outcome<'_>) -> Decision {
    let headers = outcome.headers;
    let now = outcome.now_ms;
    match classify_throttle(headers, outcome.body, outcome.burst.quota_threshold_ms, now) {
        Throttle::Quota {
            why,
            scope: Scope::Model,
        } => Decision {
            penalise: true,
            penalty_ms: retry_after_ms(headers, now),
            scope: Some(Scope::Model),
            ..Decision::new(
                Action::NextTarget,
                format!(
                    "this model's own limit is spent ({why}); the account still takes other models"
                ),
            )
        },
        Throttle::Quota {
            why,
            scope: Scope::Account,
        } => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let until = reset_seconds(headers, RESET).map_or_else(
                || retry_after_ms(headers, now),
                |reset| Some((reset * 1000.0 - now).max(0.0) as u64),
            );
            Decision {
                penalise: true,
                penalty_ms: Some(until.unwrap_or(300_000)),
                scope: Some(Scope::Account),
                ..Decision::new(Action::NextTarget, format!("quota exhausted: {why}"))
            }
        }
        Throttle::Burst { why } => {
            if outcome.same_target_attempts < outcome.burst.max_attempts {
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                let wait = (retry_after_ms(headers, now).unwrap_or(1000) as f64)
                    .min(outcome.burst.max_wait_ms) as u64;
                return Decision {
                    wait_ms: wait,
                    ..Decision::new(Action::RetrySame, format!("paced: {why}"))
                };
            }
            Decision {
                penalise: true,
                penalty_ms: Some(60_000),
                ..Decision::new(Action::NextTarget, "still throttled after pacing")
            }
        }
    }
}

/// Node's `readQuotaHeaders`: the windows a response reported, or `None` when it said nothing.
#[must_use]
pub fn read_quota_headers(headers: &HeaderMap, now_ms: f64) -> Option<Observed> {
    let five = utilization(headers, FIVE_HOUR);
    let week = utilization(headers, WEEKLY);
    if five.is_none() && week.is_none() {
        return None;
    }
    let at =
        |name: &str| reset_seconds(headers, name).map(|s| crate::model::time::iso_js(s * 1000.0));
    Some(Observed {
        five_hour: five.map(|pct| ObservedWindow {
            pct,
            resets_at: at(RESET),
        }),
        weekly: week.map(|pct| ObservedWindow {
            pct,
            resets_at: at(WEEKLY_RESET),
        }),
        fetched_at_ms: now_ms,
    })
}
