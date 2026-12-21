//! Anthropic's usage endpoint (Node's usage/anthropic.js `fetchUsage` and `normaliseUsage`):
//! the HTTP call, and the answer in the one shape every surface renders.

use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::model::js;
use crate::providers::poll::{client, finite, reset_time, windows_of};
use crate::providers::wire::retry_after_ms;
use crate::providers::{Credential, PollFailure, Reading};

const BETA_HEADER: &str = "oauth-2025-04-20";
const USAGE_TIMEOUT: Duration = Duration::from_secs(6);
const DEFAULT_RETRY_AFTER_MS: f64 = 60_000.0;

fn failure(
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

/// Ask the usage endpoint with an access token, and normalise what it says.
///
/// # Errors
///
/// The endpoint could not be read: `unauthorized` (a 401 or 403), `throttled` (a 429, with its
/// own wait), `offline`, `error`, or `unknown` (answered, but with no window in it).
pub fn poll(url: &str, credential: &Credential) -> Result<Reading, PollFailure> {
    let Credential::Secret(access_token) = credential else {
        return Err(failure("unauthorized", None, None));
    };
    let Some(client) = client(USAGE_TIMEOUT) else {
        return Err(failure("offline", Some("no HTTP client".into()), None));
    };
    let response = match client
        .get(url)
        .bearer_auth(access_token)
        .header("anthropic-beta", BETA_HEADER)
        .header("Accept", "application/json")
        .send()
    {
        Ok(response) => response,
        Err(error) => {
            tracing::debug!(%error, "usage request failed");
            return Err(failure(
                "offline",
                Some(error.without_url().to_string()),
                None,
            ));
        }
    };
    let status = response.status().as_u16();
    #[allow(clippy::cast_precision_loss)]
    let retry =
        retry_after_ms(response.headers(), crate::model::time::now_js()).map(|ms| ms as f64);
    let data = match status {
        200..=299 => match response.json::<Value>() {
            Ok(data) => data,
            Err(_) => return Err(failure("error", Some(format!("HTTP {status}")), None)),
        },
        // Which refusal it was, in the endpoint's own words (its error body holds no credential):
        // a login that works for requests yet is refused here is otherwise indistinguishable
        // from one that is gone (max, 21 Dec).
        401 | 403 => {
            let said = response
                .json::<Value>()
                .ok()
                .and_then(|body| {
                    let error = body.get("error")?;
                    let kind = error.get("type").and_then(Value::as_str).unwrap_or("error");
                    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
                    Some(format!(
                        "{kind}: {}",
                        message.chars().take(160).collect::<String>()
                    ))
                })
                .unwrap_or_default();
            return Err(failure(
                "unauthorized",
                Some(
                    format!("usage endpoint HTTP {status} {said}")
                        .trim()
                        .to_owned(),
                ),
                None,
            ));
        }
        429 => {
            return Err(failure(
                "throttled",
                None,
                Some(retry.unwrap_or(DEFAULT_RETRY_AFTER_MS)),
            ));
        }
        _ => return Err(failure("error", Some(format!("HTTP {status}")), None)),
    };
    let entry = normalise(&data).ok_or_else(|| failure("unknown", None, None))?;
    Ok(Reading {
        windows: windows_of(&entry),
        entry: Value::Object(entry),
    })
}

fn window_from(raw: Option<&Value>) -> Option<Value> {
    let pct = finite(raw?.get("utilization"))?;
    Some(
        json!({ "pct": js::number_value(pct), "resetsAt": reset_time(raw?.get("resets_at")).map_or(Value::Null, js::number_value) }),
    )
}

fn limit_window(limit: &Value) -> Option<Map<String, Value>> {
    let percent = limit.get("percent").filter(|p| !p.is_null())?;
    let pct = js::number(percent).filter(|n| n.is_finite())?;
    let severity = limit
        .get("severity")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "warning" | "critical"))
        .unwrap_or("normal");
    let mut window = Map::new();
    window.insert("pct".into(), js::number_value(pct));
    window.insert(
        "resetsAt".into(),
        reset_time(limit.get("resets_at")).map_or(Value::Null, js::number_value),
    );
    window.insert("severity".into(), severity.into());
    Some(window)
}

fn numeric(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

/// Pay-as-you-go credit, which the endpoint calls `extra_usage`; amounts are
/// in minor units when `decimal_places` says so.
fn credits_from(raw: Option<&Value>) -> Value {
    let Some(raw) = raw.filter(|r| r.is_object()) else {
        return Value::Null;
    };
    let scale = 10_f64.powf(numeric(raw.get("decimal_places")).unwrap_or(0.0));
    let amount = |field: &str| numeric(raw.get(field)).map(|v| v / scale);
    let (limit, used) = (amount("monthly_limit"), amount("used_credits"));
    let text = |field: &str| {
        raw.get(field)
            .and_then(Value::as_str)
            .map_or(Value::Null, Value::from)
    };
    let number = |n: Option<f64>| n.map_or(Value::Null, js::number_value);
    json!({
        "enabled": raw.get("is_enabled") == Some(&Value::Bool(true)),
        "currency": text("currency"),
        "limit": number(limit),
        "used": number(used),
        "remaining": number(limit.zip(used).map(|(l, u)| (l - u).max(0.0))),
        "pct": number(numeric(raw.get("utilization"))),
        "spendLimitReached": raw.get("spend_limit_reached") == Some(&Value::Bool(true)),
        "reason": text("disabled_reason"),
        "userDisabled": raw.get("user_disabled") == Some(&Value::Bool(true)),
    })
}

/// The endpoint's answer in the shape both surfaces render (Node's `normaliseUsage`):
/// `{fiveHour, weekly, scoped, credits}`, or `None` when it carries no window at all.
#[must_use]
pub fn normalise(data: &Value) -> Option<Map<String, Value>> {
    let limits: Vec<&Value> = data
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    let by_kind = |kind: &str| {
        limits
            .iter()
            .find(|l| l.get("kind").and_then(Value::as_str) == Some(kind))
    };
    let flat_or_limit = |flat: &str, kind: &str| {
        window_from(data.get(flat)).or_else(|| {
            by_kind(kind)
                .and_then(|l| limit_window(l))
                .map(Value::Object)
        })
    };
    let five_hour = flat_or_limit("five_hour", "session");
    let weekly = flat_or_limit("seven_day", "weekly_all");
    let scoped: Vec<Value> = limits
        .iter()
        .filter_map(|limit| {
            let name = limit.pointer("/scope/model/display_name")?.as_str()?;
            let mut scope = Map::new();
            scope.insert("name".into(), name.into());
            scope.extend(limit_window(limit)?);
            Some(Value::Object(scope))
        })
        .collect();
    if five_hour.is_none() && weekly.is_none() && scoped.is_empty() {
        return None;
    }
    let mut out = Map::new();
    out.insert("fiveHour".into(), five_hour.unwrap_or(Value::Null));
    out.insert("weekly".into(), weekly.unwrap_or(Value::Null));
    out.insert("scoped".into(), Value::Array(scoped));
    out.insert("credits".into(), credits_from(data.get("extra_usage")));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flat_windows_win_and_the_limits_array_fills_in() {
        let data = json!({
            "five_hour": {"utilization": 12.5, "resets_at": "2026-09-17T14:20:00+00:00"},
            "limits": [
                {"kind": "session", "percent": 99},
                {"kind": "weekly_all", "percent": 40, "severity": "warning", "resets_at": null},
                {"kind": "weekly_scoped", "percent": 7, "scope": {"model": {"display_name": "Opus"}}},
            ],
        });
        let usage = normalise(&data).unwrap();
        assert_eq!(
            usage.get("fiveHour"),
            Some(&json!({"pct": 12.5, "resetsAt": 1_789_654_800_000_i64}))
        );
        assert_eq!(
            usage.get("weekly"),
            Some(&json!({"pct": 40, "resetsAt": null, "severity": "warning"}))
        );
        assert_eq!(
            usage.get("scoped"),
            Some(&json!([{"name": "Opus", "pct": 7, "resetsAt": null, "severity": "normal"}]))
        );
        let keys: Vec<&str> = usage.keys().map(String::as_str).collect();
        assert_eq!(keys, ["fiveHour", "weekly", "scoped", "credits"]);
        let windows = windows_of(&usage);
        let names: Vec<&str> = windows.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["fiveHour", "weekly", "Opus"]);
    }

    #[test]
    fn an_answer_without_a_window_is_not_a_reading() {
        assert!(normalise(&json!({"limits": [], "five_hour": {"utilization": "n/a"}})).is_none());
        assert!(normalise(&json!({})).is_none());
    }

    #[test]
    fn credits_are_read_in_minor_units() {
        let data = json!({
            "five_hour": {"utilization": 1},
            "extra_usage": {"is_enabled": true, "currency": "USD", "decimal_places": 2,
                "monthly_limit": 5000, "used_credits": 1250, "utilization": 25.0},
        });
        let credits = normalise(&data).unwrap().get("credits").cloned().unwrap();
        assert_eq!(credits.get("limit"), Some(&json!(50)));
        assert_eq!(credits.get("remaining"), Some(&json!(37.5)));
        assert_eq!(credits.get("enabled"), Some(&json!(true)));
        assert_eq!(credits.get("reason"), Some(&Value::Null));
    }

    /// A refusal says which it was, in the endpoint's own words (max, 21 Dec: a login that works
    /// for requests was refused here, and nothing told the two causes apart).
    #[test]
    fn a_refused_poll_records_the_endpoint_s_own_reason() {
        use crate::model::testkit::{Answer, http_server};
        let (base, _) = http_server(|_| {
            Answer::status(
                401,
                r#"{"type":"error","error":{"type":"authentication_error","message":"OAuth token does not meet scope requirement user:profile"}}"#,
            )
        });
        let failed = poll(
            &format!("{base}/api/oauth/usage"),
            &Credential::Secret("t".into()),
        )
        .unwrap_err();
        assert_eq!(failed.state, "unauthorized");
        assert_eq!(
            failed.detail.as_deref(),
            Some(
                "usage endpoint HTTP 401 authentication_error: OAuth token does not meet scope requirement user:profile"
            )
        );
    }

    #[test]
    fn a_poll_with_no_secret_is_unauthorized() {
        let failed = poll("http://unused.invalid", &Credential::None).unwrap_err();
        assert_eq!(failed.state, "unauthorized");
    }
}
