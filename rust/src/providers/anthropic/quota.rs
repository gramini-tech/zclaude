//! The unified rate-limit headers Anthropic puts on every reply: the five-hour and weekly
//! windows' utilization (a 0-1 fraction, exactly 1 is full), reset (epoch seconds) and status.

use http::HeaderMap;

use crate::model::js;
use crate::providers::{Window, WindowSource, WindowStatus};

pub const FIVE_HOUR: &str = "anthropic-ratelimit-unified-5h-utilization";
pub const WEEKLY: &str = "anthropic-ratelimit-unified-7d-utilization";
pub const RESET: &str = "anthropic-ratelimit-unified-5h-reset";
pub const WEEKLY_RESET: &str = "anthropic-ratelimit-unified-7d-reset";
pub const STATUS: &str = "anthropic-ratelimit-unified-status";
pub const FIVE_HOUR_STATUS: &str = "anthropic-ratelimit-unified-5h-status";
pub const WEEKLY_STATUS: &str = "anthropic-ratelimit-unified-7d-status";
/// Which limit the reply was counted against: `five_hour`, `seven_day`, or `overage` (the plan's
/// limits are spent and the reply was billed to extra-usage credits). The value is read by its
/// word, and has not been checked against a live capture.
pub const REPRESENTATIVE_CLAIM: &str = "anthropic-ratelimit-unified-representative-claim";

pub fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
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
pub fn utilization(headers: &HeaderMap, name: &str) -> Option<f64> {
    numeric(headers, name).map(|v| if v <= 1.0 { v * 100.0 } else { v })
}

/// A reset header as epoch seconds, or `None` when not sent or not positive.
pub fn reset_seconds(headers: &HeaderMap, name: &str) -> Option<f64> {
    numeric(headers, name).filter(|v| *v > 0.0)
}

/// Whether a status header says the window is refused or used up.
pub fn spent(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.to_ascii_lowercase();
        v.contains("reject") || v.contains("exhaust") || v.contains("exceed")
    })
}

fn status_of(headers: &HeaderMap, name: &str) -> Option<WindowStatus> {
    let value = header(headers, name)?.to_ascii_lowercase();
    if spent(Some(&value)) {
        Some(WindowStatus::Rejected)
    } else if value.contains("warning") {
        Some(WindowStatus::Warning)
    } else if value.contains("allowed") {
        Some(WindowStatus::Allowed)
    } else {
        None
    }
}

/// Node's `readQuotaHeaders`: the windows a reply reported (`fiveHour`, `weekly`), empty when
/// it said nothing.
pub fn windows(headers: &HeaderMap) -> Vec<Window> {
    let five = utilization(headers, FIVE_HOUR);
    let week = utilization(headers, WEEKLY);
    let overage = header(headers, REPRESENTATIVE_CLAIM)
        .is_some_and(|claim| claim.to_ascii_lowercase().contains("overage"));
    if five.is_none() && week.is_none() && !overage {
        return Vec::new();
    }
    let window = |name: &str, pct: Option<f64>, reset: &str, status: &str| {
        pct.map(|pct| Window {
            name: name.to_owned(),
            pct,
            resets_at_ms: reset_seconds(headers, reset).map(|s| s * 1000.0),
            critical: false,
            status: status_of(headers, status),
            binds: Vec::new(),
            source: WindowSource::Header,
        })
    };
    let credits = overage.then(|| Window {
        name: "overage".to_owned(),
        pct: 100.0,
        resets_at_ms: None,
        critical: false,
        status: Some(WindowStatus::Allowed),
        binds: Vec::new(),
        source: WindowSource::Header,
    });
    [
        window("fiveHour", five, RESET, FIVE_HOUR_STATUS),
        window("weekly", week, WEEKLY_RESET, WEEKLY_STATUS),
        credits,
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut out = HeaderMap::new();
        for (name, value) in pairs {
            out.insert(
                http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        out
    }

    #[test]
    fn a_reply_counted_against_overage_says_so_beside_the_windows_and_their_statuses() {
        let reply = headers(&[
            (FIVE_HOUR, "1"),
            (FIVE_HOUR_STATUS, "rejected"),
            (WEEKLY, "0.4"),
            (WEEKLY_STATUS, "allowed"),
            (REPRESENTATIVE_CLAIM, "overage"),
        ]);
        let windows = windows(&reply);
        let names: Vec<&str> = windows.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["fiveHour", "weekly", "overage"]);
        assert_eq!(windows[0].status, Some(WindowStatus::Rejected));
        assert_eq!(windows[1].status, Some(WindowStatus::Allowed));
        let plain = headers(&[(FIVE_HOUR, "0.2"), (REPRESENTATIVE_CLAIM, "five_hour")]);
        assert_eq!(windows_named(&plain, "overage"), Vec::<Window>::new());
    }

    fn windows_named(reply: &HeaderMap, name: &str) -> Vec<Window> {
        windows(reply)
            .into_iter()
            .filter(|w| w.name == name)
            .collect()
    }
}
