//! What every usage poll shares: the HTTP client, a reset time read as epoch milliseconds, and
//! the windows ranking reads out of the normalised entry usage.json files.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Map, Value};

use super::{Window, WindowSource, WindowStatus};
use crate::model::js;
use crate::model::tiers::{Tier, Tiers};

static TABLE: OnceLock<Tiers> = OnceLock::new();

#[must_use]
pub fn client(timeout: Duration) -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .user_agent("zclaude")
        .build()
        .ok()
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
        return crate::model::usage::iso_ms(&format!("{utc}Z"));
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
    crate::model::usage::iso_ms(&format!("{stamp}Z")).map(|utc| utc - shift)
}

#[must_use]
pub fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(js::number).filter(|n| n.is_finite())
}

/// The windows of a normalised entry (`fiveHour`, `weekly`, then the scoped ones by name).
/// A scoped window binds the tier its model name belongs to; one whose scope names no model
/// the tier table knows is left out, for it binds no work zclaude can place.
#[must_use]
pub fn windows_of(entry: &Map<String, Value>) -> Vec<Window> {
    let window = |name: &str, value: &Value, binds: Vec<Tier>| {
        let pct = value.get("pct").and_then(Value::as_f64)?;
        Some(Window {
            name: name.to_owned(),
            pct,
            resets_at_ms: reset_time(value.get("resetsAt")),
            critical: value.get("severity").and_then(Value::as_str) == Some("critical"),
            status: value
                .get("status")
                .and_then(Value::as_str)
                .and_then(WindowStatus::parse),
            binds,
            source: WindowSource::Poll,
        })
    };
    let mut out: Vec<Window> = ["fiveHour", "weekly"]
        .into_iter()
        .filter_map(|name| window(name, entry.get(name)?, Vec::new()))
        .collect();
    for scoped in entry
        .get("scoped")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = scoped.get("name").and_then(Value::as_str) else {
            continue;
        };
        if let Some(tier) = TABLE.get_or_init(Tiers::built_in).of(name) {
            out.extend(window(name, scoped, vec![tier]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_entry_gives_its_windows_with_status_and_a_scoped_window_binds_its_tier() {
        let entry = json!({
            "fiveHour": { "pct": 10, "resetsAt": "2026-12-21T10:00:00.000Z", "status": "rejected" },
            "weekly": { "pct": 20, "resetsAt": 1_800_000_000_000_u64, "severity": "critical" },
            "scoped": [
                { "name": "Opus", "pct": 30, "resetsAt": null },
                { "name": "Claude Design", "pct": 40, "resetsAt": null },
            ],
        });
        let windows = windows_of(entry.as_object().unwrap());
        let names: Vec<&str> = windows.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(
            names,
            ["fiveHour", "weekly", "Opus"],
            "a scope with no model in the table is left out"
        );
        assert_eq!(windows[0].status, Some(WindowStatus::Rejected));
        assert_eq!(
            windows[0].resets_at_ms,
            crate::model::usage::iso_ms("2026-12-21T10:00:00.000Z")
        );
        assert_eq!(
            windows[1].resets_at_ms,
            Some(1_800_000_000_000.0),
            "epoch ms as the endpoint files it"
        );
        assert!(windows[1].critical && windows[1].binds.is_empty());
        assert_eq!(windows[2].binds, [Tier::T2]);
    }
}
