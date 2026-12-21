//! What every usage poll shares: the HTTP client, a reset time read as epoch milliseconds, and
//! the windows ranking reads out of the normalised entry usage.json files.

use std::time::Duration;

use serde_json::{Map, Value};

use super::{Window, WindowSource};
use crate::model::js;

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
#[must_use]
pub fn windows_of(entry: &Map<String, Value>) -> Vec<Window> {
    let window = |name: &str, value: &Value| {
        let pct = value.get("pct").and_then(Value::as_f64)?;
        Some(Window {
            name: name.to_owned(),
            pct,
            resets_at_ms: value.get("resetsAt").and_then(Value::as_f64),
            critical: value.get("severity").and_then(Value::as_str) == Some("critical"),
            status: None,
            binds: Vec::new(),
            source: WindowSource::Poll,
        })
    };
    let mut out: Vec<Window> = ["fiveHour", "weekly"]
        .into_iter()
        .filter_map(|name| window(name, entry.get(name)?))
        .collect();
    for scoped in entry
        .get("scoped")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(name) = scoped.get("name").and_then(Value::as_str) {
            out.extend(window(name, scoped));
        }
    }
    out
}
