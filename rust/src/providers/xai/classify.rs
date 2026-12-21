//! What to do about an xAI reply that is not an answer. The docs name one 429 ("sending
//! requests too frequently") and no rate-limit headers, so the two kinds are told apart by
//! the body: a pace problem (`slow_down`, "too frequently") is waited out once on the same
//! key, honouring `retry-after`; a spent budget ("credits", "spending limit") sits the account
//! out; capacity trouble on xAI's side moves on at once. The budget and capacity words are
//! inferred from the wording of other providers and unverified against a live account.

use crate::providers::chat::{common, error_words, next, paced, sits_out};
use crate::providers::{COOLDOWN_CAP_MS, Reply, Verdict};

pub fn classify(reply: &Reply<'_>) -> Verdict {
    if let Some(verdict) = common(reply) {
        return verdict;
    }
    let (code, message) = error_words(reply.body);
    let words = format!("{code} {message}");
    let has = |needles: &[&str]| needles.iter().any(|n| words.contains(n));
    if has(&["credit", "spending limit", "billing", "insufficient"]) {
        return sits_out(
            COOLDOWN_CAP_MS,
            format!("the team is out of credit ({code})"),
        );
    }
    if has(&["capacity", "overloaded", "high demand"]) {
        return sits_out(60_000, "xAI has no capacity for the model just now");
    }
    if reply.attempts < 1 {
        return paced(reply, "slow_down");
    }
    next("still throttled after one wait")
}

#[cfg(test)]
mod tests {
    use http::HeaderMap;

    use super::*;
    use crate::providers::Burst;

    fn verdict(status: u16, body: &str, retry_after: Option<&str>, attempts: u64) -> Verdict {
        let mut headers = HeaderMap::new();
        if let Some(wait) = retry_after {
            headers.insert("retry-after", wait.parse().unwrap());
        }
        classify(&Reply {
            status,
            headers: &headers,
            body: Some(body.as_bytes()),
            error: None,
            streamed: false,
            now_ms: 0.0,
            attempts,
            burst: Burst::default(),
            tier: None,
            jitter: 0.5,
        })
    }

    #[test]
    fn a_slow_down_is_waited_out_once_and_capacity_moves_on() {
        let slow = r#"{"code":"slow_down","error":"You are sending requests too frequently and have reached the rate limit."}"#;
        assert_eq!(
            verdict(429, slow, Some("3"), 0),
            Verdict::RetrySame { after_ms: 3000 }
        );
        assert!(
            matches!(
                verdict(429, slow, Some("3"), 1),
                Verdict::Next { penalty: None, .. }
            ),
            "retry-after is honoured once"
        );
        let capacity = r#"{"error":"The model is at capacity, try again later"}"#;
        assert!(matches!(
            verdict(429, capacity, None, 0),
            Verdict::Next { penalty: Some(p), .. } if p.for_ms == Some(60_000)
        ));
        let spent = r#"{"error":"Your team has either used all available credits or reached its monthly spending limit"}"#;
        assert!(matches!(
            verdict(429, spent, None, 0),
            Verdict::Next { penalty: Some(p), .. } if p.for_ms == Some(COOLDOWN_CAP_MS)
        ));
    }

    #[test]
    fn the_rest_of_the_table() {
        assert_eq!(
            verdict(400, r#"{"error":"bad"}"#, None, 0),
            Verdict::Surface
        );
        assert_eq!(verdict(415, "", None, 0), Verdict::Surface);
        assert!(matches!(
            verdict(401, "", None, 0),
            Verdict::Next {
                penalty: Some(_),
                ..
            }
        ));
        assert!(matches!(
            verdict(404, "", None, 0),
            Verdict::Next { penalty: None, .. }
        ));
        assert_eq!(
            verdict(500, "", None, 0),
            Verdict::RetrySame { after_ms: 500 }
        );
        assert_eq!(verdict(200, "", None, 0), Verdict::Serve);
    }
}
