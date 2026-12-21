//! Z.ai's quota endpoint (Node's usage/zai.js `fetchQuota`): several limits per window, of
//! which the one nearest its ceiling is what stops you first.

use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::model::js;
use crate::providers::poll::{client, finite, reset_time, windows_of};
use crate::providers::{Credential, PollFailure, Reading};

const ZAI_TIMEOUT: Duration = Duration::from_secs(3);

/// Z.ai's quota limits for a key, or `None` when it did not answer usably.
fn fetch_quota(url: &str, api_key: &str) -> Option<Vec<Value>> {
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

/// Z.ai reports window units as numbers: 3 (and 5) is the rolling 5 hours, 6 the week.
fn slot(unit: Option<&Value>) -> Option<&'static str> {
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

/// The limit nearest its ceiling in each of the five-hour and weekly windows.
#[must_use]
pub fn windows(limits: &[Value]) -> (Value, Value) {
    let worst = |name: &str| {
        let mut found: Vec<(f64, Value)> = limits
            .iter()
            .filter(|l| slot(l.get("unit")) == Some(name))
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

/// The key's windows.
///
/// # Errors
///
/// `unauthorized` without a key, `offline` when Z.ai did not answer usably, `unknown` when
/// it answered with neither window.
pub fn poll(url: &str, credential: &Credential) -> Result<Reading, PollFailure> {
    let Credential::Secret(key) = credential else {
        return Err(PollFailure::new("unauthorized"));
    };
    let limits = fetch_quota(url, key).ok_or_else(|| PollFailure::new("offline"))?;
    let (five_hour, weekly) = windows(&limits);
    if five_hour.is_null() && weekly.is_null() {
        return Err(PollFailure::new("unknown"));
    }
    let mut entry = Map::new();
    entry.insert("fiveHour".into(), five_hour);
    entry.insert("weekly".into(), weekly);
    entry.insert("scoped".into(), json!([]));
    // A GLM coding plan has no pay-as-you-go tier to report.
    entry.insert("credits".into(), Value::Null);
    Ok(Reading {
        windows: windows_of(&entry),
        entry: Value::Object(entry),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_limit_nearest_its_ceiling_per_window() {
        let limits = vec![
            json!({"unit": 3, "percentage": 10, "nextResetTime": 1000}),
            json!({"unit": 3, "percentage": 60, "nextResetTime": 2000}),
            json!({"unit": "6", "percentage": 5}),
            json!({"unit": 6, "percentage": "n/a"}),
            json!({"unit": 9, "percentage": 99}),
        ];
        let (five, week) = windows(&limits);
        assert_eq!(five, json!({"pct": 60, "resetsAt": 2000}));
        assert_eq!(week, json!({"pct": 5, "resetsAt": null}));
    }
}
