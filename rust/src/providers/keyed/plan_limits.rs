//! What to do after a reply of Google's plan endpoint (`interactions:createPerUserQuota`): a
//! person's plan, whose three refusals mean unlike things.
//!
//! | reply | verdict |
//! |---|---|
//! | 401 | the token had again |
//! | 403 | the account out for the cap: no plan that is good here, or a client Google does not let in |
//! | 400 "not supported for per-user quota", 429 with a quota of zero or a bare "upgrade your tier" | the request's tier out for the cap: a model that the plan lacks |
//! | 400 about the location | the account out for the cap |
//! | 429 of the day's or the month's allowance, or a wait of five minutes | the account out until its reset, at most the cap |
//! | 429 otherwise | a burst: once more after the wait it names, else the account out for that long |
//! | 503, 504 | twice more, after 2 s and 4 s: one that was let in counts against the plan |
//!
//! Google can send a short default `Retry-After` with a spent allowance, so only a wait of five
//! minutes counts as a reset by itself. The words are those of `anomalyco/opencode` (MIT),
//! `packages/core/src/plugin/provider/google-ai-plan.ts`, read 25 Dec 2026.

use crate::providers::google::verdict::Facts;
use crate::providers::wire::retry_after_ms;
use crate::providers::{COOLDOWN_CAP_MS, Penalty, PenaltyScope, Reply, Verdict, chat};

/// A wait from which on a 429 is a spent allowance.
const RESET_MS: u64 = 300_000;
/// The wait of a burst that names none.
const BURST_MS: u64 = 15_000;
/// The longest wait of a burst that the request itself waits out, once.
const WAITS_MS: u64 = 20_000;
/// Times a reply with no room is asked for again.
const AGAIN: u64 = 2;

/// The verdict of a reply; `None` leaves it to what every row does.
pub fn classify(reply: &Reply<'_>) -> Option<Verdict> {
    if reply.error.is_some() {
        return None;
    }
    let facts = Facts::of(reply.body);
    let said = facts.message.to_lowercase();
    match reply.status {
        400 if says(
            &said,
            &[
                "not supported for per-user quota",
                "isn't supported for this request",
                "aren't supported for this request",
            ],
        ) =>
        {
            Some(not_in_the_plan(reply, &facts))
        }
        400 if says(
            &said,
            &[
                "location is not supported",
                "not available in your current location",
            ],
        ) =>
        {
            Some(chat::sits_out(
                COOLDOWN_CAP_MS,
                "Google does not offer the plan where this machine is",
            ))
        }
        403 => Some(chat::sits_out(COOLDOWN_CAP_MS, refused(reply, &facts))),
        429 => Some(limited(reply, &facts, &said)),
        503 | 504 if reply.attempts < AGAIN => Some(Verdict::RetrySame {
            after_ms: 2_000 << reply.attempts,
        }),
        503 | 504 => Some(chat::next(format!("no room at Google ({})", reply.status))),
        _ => None,
    }
}

fn says(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

/// A 403: a matter of how the client is set up, else no plan that is good here.
fn refused(reply: &Reply<'_>, facts: &Facts) -> String {
    let body = String::from_utf8_lossy(reply.body.unwrap_or_default()).to_lowercase();
    let set_up = [
        "scope",
        "service_disabled",
        "serviceusage",
        "oauth client is not authorized",
    ];
    if says(&body, &set_up) {
        format!(
            "Google does not let this client id in ({})",
            facts.describe(403)
        )
    } else {
        format!(
            "the Google account has no plan that is good here ({})",
            facts.describe(403)
        )
    }
}

fn not_in_the_plan(reply: &Reply<'_>, facts: &Facts) -> Verdict {
    let why = format!(
        "the plan does not have that model ({})",
        facts.describe(reply.status)
    );
    Verdict::Next {
        penalty: reply.tier.map(|tier| Penalty {
            scope: PenaltyScope::Tiers(vec![tier]),
            for_ms: Some(COOLDOWN_CAP_MS),
            why: why.clone(),
        }),
        why,
    }
}

fn limited(reply: &Reply<'_>, facts: &Facts, said: &str) -> Verdict {
    let wait = retry_after_ms(reply.headers, reply.now_ms)
        .filter(|ms| *ms > 0)
        .or(facts.retry_ms)
        .or_else(|| wait_in(said));
    let spent_words = (said.contains("reached your monthly") || said.contains("reached today's"))
        && says(said, &["allowance", "limit"]);
    // "Rate limit exceeded for model x (limit: 0 requests per month)", Google's short form.
    let by_period = said.contains("rate limit exceeded") && says(said, &["per month)", "per day)"]);
    let upgrade =
        said.contains("please upgrade your tier") && !said.contains("retry in") && wait.is_none();
    if (by_period && said.contains("(limit: 0 ")) || (!spent_words && (facts.zero_quota || upgrade))
    {
        return not_in_the_plan(reply, facts);
    }
    let long = facts.quotas.iter().any(|id| {
        says(id, &["Month", "Per30Days", "Week", "PerDay"]) // the period in a quota's id
    });
    if spent_words || by_period || long || wait.is_some_and(|ms| ms >= RESET_MS) {
        // A short wait beside a spent allowance is Google's default, not its reset.
        let reset = wait.filter(|ms| *ms >= RESET_MS).unwrap_or(COOLDOWN_CAP_MS);
        return chat::sits_out(
            reset.min(COOLDOWN_CAP_MS),
            format!("the plan's allowance is spent ({})", facts.describe(429)),
        );
    }
    let wait = wait.unwrap_or(BURST_MS);
    if reply.attempts < 1 && wait <= WAITS_MS {
        return Verdict::RetrySame { after_ms: wait };
    }
    chat::sits_out(
        wait,
        format!("Google is slowing it down ({})", facts.describe(429)),
    )
}

/// The wait that a message names: "please retry in 5h18m24s".
fn wait_in(said: &str) -> Option<u64> {
    let (_, rest) = said.split_once("retry in ")?;
    let mut total = 0.0;
    let mut number = String::new();
    for c in rest.chars() {
        let unit = match c {
            '0'..='9' | '.' => {
                number.push(c);
                continue;
            }
            'h' => 3_600_000.0,
            'm' => 60_000.0,
            's' => 1_000.0,
            _ => break,
        };
        let Ok(count) = number.parse::<f64>() else {
            break;
        };
        total += count * unit;
        number.clear();
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // checked above zero
    (total > 0.0).then(|| total.ceil() as u64)
}

#[cfg(test)]
mod tests {
    use http::HeaderMap;
    use serde_json::{Value, json};

    use super::*;
    use crate::model::tiers::Tier;
    use crate::providers::Burst;
    use crate::providers::keyed::driver;

    fn verdict(status: u16, body: &Value, wait: Option<&str>, attempts: u64) -> Verdict {
        let mut headers = HeaderMap::new();
        if let Some(wait) = wait {
            headers.insert("retry-after", wait.parse().unwrap());
        }
        let body = body.to_string();
        driver("google-ai-plan").unwrap().classify(&Reply {
            status,
            headers: &headers,
            body: Some(body.as_bytes()),
            error: None,
            streamed: false,
            now_ms: 0.0,
            attempts,
            burst: Burst::default(),
            tier: Some(Tier::T3),
            jitter: 0.5,
        })
    }

    /// An error as Google writes one, with a quota's id and value and the wait it names.
    fn error(message: &str, quota: Option<(&str, Value)>, wait: Option<&str>) -> Value {
        let mut details = Vec::new();
        if let Some((id, value)) = quota {
            details.push(
                json!({"@type": "type.googleapis.com/google.rpc.QuotaFailure",
                "violations": [{"quotaId": id, "quotaValue": value}]}),
            );
        }
        if let Some(wait) = wait {
            details.push(
                json!({"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": wait}),
            );
        }
        json!({"error": {"code": 429, "message": message, "status": "RESOURCE_EXHAUSTED", "details": details}})
    }

    /// How long who sits out: the account, or the tier that was asked for.
    fn out(verdict: &Verdict) -> (&'static str, u64) {
        match verdict {
            Verdict::Next {
                penalty: Some(penalty),
                ..
            } => match &penalty.scope {
                PenaltyScope::Account => ("account", penalty.for_ms.unwrap()),
                PenaltyScope::Tiers(tiers) => {
                    assert_eq!(tiers, &[Tier::T3]);
                    ("tier", penalty.for_ms.unwrap())
                }
            },
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_model_that_the_plan_lacks_costs_only_its_tier() {
        let lacks = ("tier", COOLDOWN_CAP_MS);
        for body in [
            error("Quota exceeded.", Some(("PerUserPerDay", json!("0"))), None),
            error(
                "Quota exceeded.",
                Some(("PerUserPerMinute", json!(0))),
                None,
            ),
            error(
                "Rate limit exceeded for model x (limit: 0 requests per month)",
                None,
                None,
            ),
            error("Not for you. Please upgrade your tier.", None, None),
        ] {
            assert_eq!(out(&verdict(429, &body, None, 0)), lacks, "{body}");
        }
        for words in [
            "x is not supported for per-user quota",
            "Files aren't supported for this request",
        ] {
            assert_eq!(
                out(&verdict(400, &error(words, None, None), None, 0)),
                lacks
            );
        }
        let bad = error("Invalid value at 'input'", None, None);
        assert_eq!(verdict(400, &bad, None, 0), Verdict::Surface);
    }

    #[test]
    fn a_spent_allowance_waits_for_its_reset_and_not_for_the_default_wait() {
        let five_hours = 19_104_000;
        for (body, wait, ms) in [
            (
                error("Spent. Please retry in 5h18m24s.", None, None),
                None,
                five_hours,
            ),
            (error("Spent.", None, Some("19104s")), None, five_hours),
            (error("Spent.", None, None), Some("19104"), five_hours),
            (
                error("You've reached your monthly Ultra allowance.", None, None),
                Some("30"),
                COOLDOWN_CAP_MS,
            ),
            // The words win over a quota of zero: this account had the model yesterday.
            (
                error(
                    "You reached today's limit.",
                    Some(("PerDay", json!("0"))),
                    None,
                ),
                None,
                COOLDOWN_CAP_MS,
            ),
            (
                error(
                    "Rate limit exceeded (limit: 50 requests per day)",
                    None,
                    None,
                ),
                None,
                COOLDOWN_CAP_MS,
            ),
            (
                error("Spent.", Some(("TokensPerUserPer30Days", json!("9"))), None),
                None,
                COOLDOWN_CAP_MS,
            ),
            (
                error("Spent.", None, Some("999999s")),
                None,
                COOLDOWN_CAP_MS,
            ),
        ] {
            assert_eq!(
                out(&verdict(429, &body, wait, 0)),
                ("account", ms),
                "{body}"
            );
        }
    }

    #[test]
    fn a_burst_is_waited_out_once() {
        let burst = error(
            "Quota exceeded.",
            Some(("RequestsPerMinute", json!("10"))),
            None,
        );
        assert_eq!(
            verdict(429, &burst, None, 0),
            Verdict::RetrySame { after_ms: BURST_MS }
        );
        assert_eq!(
            verdict(429, &burst, Some("3"), 0),
            Verdict::RetrySame { after_ms: 3_000 }
        );
        assert_eq!(out(&verdict(429, &burst, Some("3"), 1)), ("account", 3_000));
        assert_eq!(
            out(&verdict(429, &burst, Some("60"), 0)),
            ("account", 60_000)
        );
    }

    #[test]
    fn who_is_not_let_in_is_told_why_and_a_full_house_is_asked_twice_more() {
        let why = |verdict: Verdict| match verdict {
            Verdict::Next { why, .. } => why,
            other => panic!("{other:?}"),
        };
        let none = verdict(403, &error("Permission denied.", None, None), None, 0);
        assert_eq!(out(&none), ("account", COOLDOWN_CAP_MS));
        assert!(why(none).contains("no plan that is good here"));
        let set_up = error(
            "Request had insufficient authentication scopes.",
            None,
            None,
        );
        assert!(why(verdict(403, &set_up, None, 0)).contains("client id"));
        let place = error(
            "User location is not supported for the API use.",
            None,
            None,
        );
        assert!(why(verdict(400, &place, None, 0)).contains("where this machine is"));
        assert_eq!(verdict(401, &json!({}), None, 0), Verdict::Reauth);
        let full = json!({});
        assert_eq!(
            verdict(503, &full, None, 0),
            Verdict::RetrySame { after_ms: 2_000 }
        );
        assert_eq!(
            verdict(504, &full, None, 1),
            Verdict::RetrySame { after_ms: 4_000 }
        );
        assert!(matches!(
            verdict(503, &full, None, 2),
            Verdict::Next { penalty: None, .. }
        ));
        assert_eq!(verdict(200, &full, None, 0), Verdict::Serve);
    }
}
