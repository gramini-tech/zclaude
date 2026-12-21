//! What to do about an `OpenAI` reply that is not an answer. A 429 is two things with one
//! status: `insufficient_quota` (the money or the plan is spent: another account) and
//! `rate_limit_exceeded` (too fast: pace on this one). The code in the body decides, never
//! the status.

use crate::providers::chat::{common, error_words, paced, sits_out};
use crate::providers::{COOLDOWN_CAP_MS, Reply, Verdict};

/// Error codes that mean the account cannot pay, whatever the pace.
const SPENT: [&str; 3] = [
    "insufficient_quota",
    "billing_hard_limit_reached",
    "billing_not_active",
];

pub fn classify(reply: &Reply<'_>) -> Verdict {
    if let Some(verdict) = common(reply) {
        return verdict;
    }
    let (code, _) = error_words(reply.body);
    if SPENT.contains(&code.as_str()) {
        return sits_out(
            COOLDOWN_CAP_MS,
            format!("the account is out of quota ({code})"),
        );
    }
    paced(
        reply,
        if code.is_empty() {
            "rate limited"
        } else {
            &code
        },
    )
}

#[cfg(test)]
mod tests {
    use http::HeaderMap;

    use super::*;
    use crate::providers::{Burst, Verdict};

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

    fn penalty_ms(verdict: &Verdict) -> Option<u64> {
        match verdict {
            Verdict::Next { penalty, .. } => penalty.as_ref().and_then(|p| p.for_ms),
            _ => None,
        }
    }

    #[test]
    fn a_429_is_judged_by_its_code_not_its_status() {
        let spent = r#"{"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"You exceeded your current quota"}}"#;
        assert_eq!(
            penalty_ms(&verdict(429, spent, None, 0)),
            Some(COOLDOWN_CAP_MS)
        );
        let hard = r#"{"error":{"code":"billing_hard_limit_reached"}}"#;
        assert_eq!(
            penalty_ms(&verdict(429, hard, None, 0)),
            Some(COOLDOWN_CAP_MS)
        );
        let fast = r#"{"error":{"type":"requests","code":"rate_limit_exceeded"}}"#;
        assert_eq!(
            verdict(429, fast, Some("2"), 0),
            Verdict::RetrySame { after_ms: 2000 }
        );
        assert_eq!(
            verdict(429, fast, None, 1),
            Verdict::RetrySame { after_ms: 1000 }
        );
        assert_eq!(
            penalty_ms(&verdict(429, fast, None, 2)),
            Some(60_000),
            "pacing is bounded"
        );
        assert_eq!(
            penalty_ms(&verdict(429, fast, Some("300"), 0)),
            Some(300_000),
            "a long wait is a spent limit"
        );
        let slow = r#"{"error":{"code":"slow_down"}}"#;
        assert_eq!(
            verdict(429, slow, None, 0),
            Verdict::RetrySame { after_ms: 1000 }
        );
    }

    #[test]
    fn the_rest_of_the_table() {
        let context = r#"{"error":{"code":"context_length_exceeded","message":"too long"}}"#;
        assert_eq!(
            verdict(400, context, None, 0),
            Verdict::Surface,
            "Claude Code compacts on it"
        );
        assert_eq!(verdict(422, "{}", None, 0), Verdict::Surface);
        let key = r#"{"error":{"code":"invalid_api_key"}}"#;
        assert_eq!(penalty_ms(&verdict(401, key, None, 0)), Some(3_600_000));
        assert_eq!(penalty_ms(&verdict(403, "{}", None, 0)), Some(600_000));
        assert_eq!(verdict(200, "", None, 0), Verdict::Serve);
        assert!(matches!(
            verdict(404, "{}", None, 0),
            Verdict::Next { penalty: None, .. }
        ));
        assert_eq!(
            verdict(503, "{}", None, 0),
            Verdict::RetrySame { after_ms: 500 }
        );
        assert_eq!(
            penalty_ms(&verdict(503, "{}", None, 1)),
            None,
            "second 5xx moves on, unpenalised"
        );
    }
}
