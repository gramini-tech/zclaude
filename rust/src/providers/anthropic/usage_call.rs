//! The call to Anthropic's usage endpoint, and what it means when it answers with none.

use std::time::Duration;

use reqwest::blocking::Response;
use serde_json::Value;

use crate::providers::PollFailure;
use crate::providers::poll::client;
use crate::providers::wire::retry_after_ms;

const BETA_HEADER: &str = "oauth-2025-04-20";
const USAGE_TIMEOUT: Duration = Duration::from_secs(6);
const DEFAULT_RETRY_AFTER_MS: f64 = 60_000.0;

pub(super) fn failure(
    state: &'static str,
    detail: Option<String>,
    retry_after_ms: Option<f64>,
) -> PollFailure {
    PollFailure {
        state,
        detail,
        retry_after_ms,
    }
}

/// What the endpoint answers to a token.
pub(super) fn asked(url: &str, access_token: &str) -> Result<Value, PollFailure> {
    let response = sent(url, access_token)?;
    let status = response.status().as_u16();
    if (200..=299).contains(&status) {
        let data = response.json();
        data.map_err(|_| failure("error", Some(format!("HTTP {status}")), None))
    } else {
        Err(refused(status, response))
    }
}

fn sent(url: &str, access_token: &str) -> Result<Response, PollFailure> {
    let client = client(USAGE_TIMEOUT);
    let client = client.ok_or_else(|| failure("offline", Some("no HTTP client".into()), None))?;
    let request = client.get(url).bearer_auth(access_token);
    let request = request.header("anthropic-beta", BETA_HEADER);
    let sent = request.header("Accept", "application/json").send();
    sent.map_err(|error| {
        tracing::debug!(%error, "usage request failed");
        failure("offline", Some(error.without_url().to_string()), None)
    })
}

/// Which refusal it was, in the endpoint's own words (its error body holds no credential): a login
/// that works for requests yet is refused here is otherwise indistinguishable from one that is gone.
fn refused(status: u16, response: Response) -> PollFailure {
    match status {
        401 | 403 => {
            let said = response.json::<Value>().ok().as_ref().and_then(words);
            let said = format!("usage endpoint HTTP {status} {}", said.unwrap_or_default());
            failure("unauthorized", Some(said.trim().to_owned()), None)
        }
        429 => {
            let wait = retry_after_ms(response.headers(), crate::model::time::now_js());
            #[allow(clippy::cast_precision_loss)]
            let wait = wait.map_or(DEFAULT_RETRY_AFTER_MS, |ms| ms as f64);
            failure("throttled", None, Some(wait))
        }
        _ => failure("error", Some(format!("HTTP {status}")), None),
    }
}

/// The words of an error's body.
fn words(body: &Value) -> Option<String> {
    let error = body.get("error")?;
    let of = |name| error.get(name).and_then(Value::as_str);
    let message = of("message").unwrap_or_default().chars().take(160);
    let message: String = message.collect();
    Some(format!("{}: {message}", of("type").unwrap_or("error")))
}
