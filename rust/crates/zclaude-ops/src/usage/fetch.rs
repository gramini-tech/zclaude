//! One provider's answer to "how much is left" (Node's usage/anthropic.js and
//! zai.js `fetchQuota`): the HTTP call, and the answer in the one shape every
//! surface renders. A lookup never throws; it returns a state.

use std::time::Duration;

use serde_json::{Map, Value, json};
use zclaude_core::js;

const BETA_HEADER: &str = "oauth-2025-04-20";
const USAGE_TIMEOUT: Duration = Duration::from_secs(6);
const ZAI_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_RETRY_AFTER_MS: f64 = 60_000.0;

/// The URLs a lookup calls (a field so a test can point them at a local server).
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub anthropic_usage: String,
    pub zai_quota: String,
}

impl Endpoints {
    /// Anthropic's usage endpoint and Z.ai's quota endpoint under `ZCLAUDE_BASE_URL`.
    #[must_use]
    pub fn live(zai_base: Option<&str>) -> Self {
        let base = zai_base.unwrap_or("https://api.z.ai").trim_end_matches('/');
        Self {
            anthropic_usage: "https://api.anthropic.com/api/oauth/usage".to_owned(),
            zai_quota: format!("{base}/api/monitor/usage/quota/limit"),
        }
    }
}

/// What a provider answered, before it is shaped.
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub state: &'static str,
    pub data: Option<Value>,
    pub retry_after_ms: Option<f64>,
    pub detail: Option<String>,
}

impl Answer {
    fn state(state: &'static str) -> Self {
        Self {
            state,
            data: None,
            retry_after_ms: None,
            detail: None,
        }
    }
}

fn client(timeout: Duration) -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .user_agent("zclaude")
        .build()
        .ok()
}

/// Ask the usage endpoint with an access token.
#[must_use]
pub fn fetch_usage(url: &str, access_token: &str) -> Answer {
    let Some(client) = client(USAGE_TIMEOUT) else {
        return Answer {
            detail: Some("no HTTP client".into()),
            ..Answer::state("offline")
        };
    };
    let sent = client
        .get(url)
        .bearer_auth(access_token)
        .header("anthropic-beta", BETA_HEADER)
        .header("Accept", "application/json")
        .send();
    let response = match sent {
        Ok(response) => response,
        Err(error) => {
            tracing::debug!(%error, "usage request failed");
            return Answer {
                detail: Some(error.without_url().to_string()),
                ..Answer::state("offline")
            };
        }
    };
    let status = response.status().as_u16();
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| s * 1000.0);
    match status {
        200..=299 => match response.json::<Value>() {
            Ok(data) => Answer {
                data: Some(data),
                ..Answer::state("ok")
            },
            Err(_) => Answer {
                detail: Some(format!("HTTP {status}")),
                ..Answer::state("error")
            },
        },
        401 | 403 => Answer::state("unauthorized"),
        429 => Answer {
            retry_after_ms: Some(retry.unwrap_or(DEFAULT_RETRY_AFTER_MS)),
            ..Answer::state("throttled")
        },
        _ => Answer {
            detail: Some(format!("HTTP {status}")),
            ..Answer::state("error")
        },
    }
}

/// Z.ai's quota limits for a key, or `None` when it did not answer usably (Node's `fetchQuota`).
#[must_use]
pub fn fetch_zai_quota(url: &str, api_key: &str) -> Option<Vec<Value>> {
    let response = client(ZAI_TIMEOUT)?
        .get(url)
        .header("Authorization", api_key)
        .header("Accept-Language", "en-US,en")
        .header("Accept", "application/json")
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: Value = response.json().ok()?;
    let data = body.get("data").filter(|d| d.is_object()).unwrap_or(&body);
    Some(
        data.get("limits")
            .and_then(Value::as_array)
            .map(|limits| limits.iter().filter(|l| l.is_object()).cloned().collect())
            .unwrap_or_default(),
    )
}

/// A reset time as epoch ms: a number as it is, an ISO string (with a UTC
/// offset and any fraction) parsed (Node's `resetTime`).
#[must_use]
pub fn reset_time(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|n| n.is_finite()),
        Value::String(text) if !text.is_empty() => parse_iso(text),
        _ => None,
    }
}

fn parse_iso(text: &str) -> Option<f64> {
    if let Some(utc) = text.strip_suffix('Z') {
        return zclaude_core::usage::iso_ms(&format!("{utc}Z"));
    }
    let split = text.len().checked_sub(6)?;
    let (stamp, offset) = (text.get(..split)?, text.get(split..)?);
    let sign = match offset.get(..1)? {
        "+" => 1.0,
        "-" => -1.0,
        _ => return None,
    };
    let (hours, minutes) = offset.get(1..)?.split_once(':')?;
    let shift =
        sign * (hours.parse::<f64>().ok()? * 60.0 + minutes.parse::<f64>().ok()?) * 60_000.0;
    zclaude_core::usage::iso_ms(&format!("{stamp}Z")).map(|utc| utc - shift)
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(js::number).filter(|n| n.is_finite())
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

/// Z.ai reports window units as numbers: 3 (and 5) is the rolling 5 hours, 6 the week.
fn zai_slot(unit: Option<&Value>) -> Option<&'static str> {
    let unit = match unit? {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    match unit.as_str() {
        "3" | "5" => Some("fiveHour"),
        "6" => Some("weekly"),
        _ => None,
    }
}

/// Z.ai reports several limits per window; the one nearest its ceiling is what stops you first.
#[must_use]
pub fn zai_windows(limits: &[Value]) -> (Value, Value) {
    let worst = |slot: &str| {
        let mut found: Vec<(f64, Value)> = limits
            .iter()
            .filter(|l| zai_slot(l.get("unit")) == Some(slot))
            .filter_map(|l| {
                // `Number(null)` is 0, so a null percentage reads as an empty window, as in Node.
                let pct = finite(l.get("percentage"))?;
                let reset = l
                    .get("nextResetTime")
                    .filter(|v| !v.is_null())
                    .or_else(|| l.get("next_reset_time"));
                let resets = reset_time(reset).map_or(Value::Null, js::number_value);
                Some((
                    pct,
                    json!({ "pct": js::number_value(pct), "resetsAt": resets }),
                ))
            })
            .collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found
            .into_iter()
            .next()
            .map_or(Value::Null, |(_, window)| window)
    };
    (worst("fiveHour"), worst("weekly"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_times_parse_utc_offsets_and_long_fractions() {
        let at = |s: &str| reset_time(Some(&json!(s)));
        assert_eq!(
            at("2026-09-17T14:20:00.133466+00:00"),
            Some(1_789_654_800_133.0)
        );
        assert_eq!(at("2026-09-17T14:20:00Z"), Some(1_789_654_800_000.0));
        assert_eq!(at("2026-09-17T16:20:00+02:00"), Some(1_789_654_800_000.0));
        assert_eq!(at("not a time"), None);
        assert_eq!(reset_time(Some(&json!(12_345))), Some(12_345.0));
        assert_eq!(reset_time(Some(&Value::Null)), None);
    }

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

    #[test]
    fn zai_takes_the_limit_nearest_its_ceiling_per_window() {
        let limits = vec![
            json!({"unit": 3, "percentage": 10, "nextResetTime": 1000}),
            json!({"unit": 3, "percentage": 60, "nextResetTime": 2000}),
            json!({"unit": "6", "percentage": 5}),
            json!({"unit": 6, "percentage": "n/a"}),
            json!({"unit": 9, "percentage": 99}),
        ];
        let (five, week) = zai_windows(&limits);
        assert_eq!(five, json!({"pct": 60, "resetsAt": 2000}));
        assert_eq!(week, json!({"pct": 5, "resetsAt": null}));
    }
}
