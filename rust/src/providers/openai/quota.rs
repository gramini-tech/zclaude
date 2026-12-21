//! The windows an `OpenAI` reply reports: `x-ratelimit-*` on an API key (requests and tokens
//! per minute, as what is left of a limit) and Codex's `x-codex-primary-*` and
//! `x-codex-secondary-*` on a Sign in with `ChatGPT` login (the five-hour and weekly windows, as
//! a percentage used).

use http::HeaderMap;

use crate::providers::chat::text;
use crate::providers::{Window, WindowSource, WindowStatus};

/// A Go duration (`1s`, `6m0s`, `20ms`, `1h2m3.5s`) in milliseconds.
fn go_duration_ms(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut rest = text.trim();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let number: f64 = rest.get(..digits)?.parse().ok()?;
        let after = rest.get(digits..)?;
        let unit_len = after
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(after.len());
        let scale = match after.get(..unit_len)? {
            "h" => 3_600_000.0,
            "m" => 60_000.0,
            "s" => 1000.0,
            "ms" => 1.0,
            "us" | "µs" => 0.001,
            _ => return None,
        };
        total += number * scale;
        rest = after.get(unit_len..)?;
    }
    Some(total)
}

fn number(headers: &HeaderMap, name: &str) -> Option<f64> {
    text(headers, name)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|n| n.is_finite())
}

/// One limit as a window: its percentage used from what is left of it.
fn limit(headers: &HeaderMap, now_ms: f64, kind: &str, name: &str) -> Option<Window> {
    let total = number(headers, &format!("x-ratelimit-limit-{kind}"))?;
    let left = number(headers, &format!("x-ratelimit-remaining-{kind}"))?;
    if total <= 0.0 {
        return None;
    }
    let pct = ((total - left) / total * 100.0).clamp(0.0, 100.0);
    Some(Window {
        name: name.to_owned(),
        pct,
        resets_at_ms: text(headers, &format!("x-ratelimit-reset-{kind}"))
            .and_then(go_duration_ms)
            .map(|wait| now_ms + wait),
        critical: left <= 0.0,
        status: Some(if left <= 0.0 {
            WindowStatus::Rejected
        } else {
            WindowStatus::Allowed
        }),
        binds: Vec::new(),
        source: WindowSource::Header,
    })
}

/// Requests and tokens left in the current minute.
pub fn rate_limit_windows(headers: &HeaderMap, now_ms: f64) -> Vec<Window> {
    [
        limit(headers, now_ms, "requests", "requestsPerMinute"),
        limit(headers, now_ms, "tokens", "tokensPerMinute"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// A window length as the pages name it: five hours, a week, else its minutes.
fn window_name(minutes: Option<f64>, fallback: &str) -> String {
    match minutes {
        Some(m) if (m - 300.0).abs() < 1.0 => "fiveHour".to_owned(),
        Some(m) if (m - 10_080.0).abs() < 1.0 => "weekly".to_owned(),
        Some(m) => format!("{m}m"),
        None => fallback.to_owned(),
    }
}

/// Codex's two windows (`primary`, `secondary`).
pub fn codex_windows(headers: &HeaderMap, now_ms: f64) -> Vec<Window> {
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|which| {
            let pct = number(headers, &format!("x-codex-{which}-used-percent"))?;
            let minutes = number(headers, &format!("x-codex-{which}-window-minutes"));
            // An epoch in seconds, or in milliseconds; else the seconds left.
            let resets_at_ms = number(headers, &format!("x-codex-{which}-reset-at"))
                .map(|at| if at > 1e11 { at } else { at * 1000.0 })
                .or_else(|| {
                    number(headers, &format!("x-codex-{which}-reset-after-seconds"))
                        .map(|s| now_ms + s * 1000.0)
                });
            Some(Window {
                name: window_name(minutes, which),
                pct: pct.clamp(0.0, 100.0),
                resets_at_ms,
                critical: pct >= 100.0,
                status: Some(if pct >= 100.0 {
                    WindowStatus::Rejected
                } else {
                    WindowStatus::Allowed
                }),
                binds: Vec::new(),
                source: WindowSource::Header,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut out = HeaderMap::new();
        for (k, v) in pairs {
            out.insert(
                http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        out
    }

    #[test]
    fn go_durations_read_as_openai_writes_them() {
        assert_eq!(go_duration_ms("1s"), Some(1000.0));
        assert_eq!(go_duration_ms("6m0s"), Some(360_000.0));
        assert_eq!(go_duration_ms("20ms"), Some(20.0));
        assert_eq!(go_duration_ms("1h2m3.5s"), Some(3_723_500.0));
        assert_eq!(go_duration_ms("soon"), None);
        assert_eq!(go_duration_ms(""), None);
    }

    #[test]
    fn an_api_key_reply_reports_requests_and_tokens_used() {
        // Headers as api.openai.com sends them (platform docs, "Rate limits").
        let headers = map(&[
            ("x-ratelimit-limit-requests", "500"),
            ("x-ratelimit-remaining-requests", "400"),
            ("x-ratelimit-reset-requests", "120ms"),
            ("x-ratelimit-limit-tokens", "30000"),
            ("x-ratelimit-remaining-tokens", "0"),
            ("x-ratelimit-reset-tokens", "6m0s"),
        ]);
        let windows = rate_limit_windows(&headers, 1000.0);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].name, "requestsPerMinute");
        assert!((windows[0].pct - 20.0).abs() < 1e-9);
        assert_eq!(windows[0].resets_at_ms, Some(1120.0));
        assert_eq!(windows[0].status, Some(WindowStatus::Allowed));
        assert!((windows[1].pct - 100.0).abs() < 1e-9);
        assert_eq!(windows[1].status, Some(WindowStatus::Rejected));
        assert!(windows[1].critical);
        assert!(
            rate_limit_windows(&HeaderMap::new(), 0.0).is_empty(),
            "silence is no window"
        );
    }

    #[test]
    fn a_codex_reply_reports_its_five_hour_and_weekly_windows() {
        let headers = map(&[
            ("x-codex-primary-used-percent", "42.5"),
            ("x-codex-primary-window-minutes", "300"),
            ("x-codex-primary-reset-at", "1797825600"),
            ("x-codex-secondary-used-percent", "100"),
            ("x-codex-secondary-window-minutes", "10080"),
            ("x-codex-secondary-reset-after-seconds", "3600"),
        ]);
        let windows = codex_windows(&headers, 1_797_811_200_000.0);
        assert_eq!(windows[0].name, "fiveHour");
        assert!((windows[0].pct - 42.5).abs() < 1e-9);
        assert_eq!(windows[0].resets_at_ms, Some(1_797_825_600_000.0));
        assert_eq!(windows[1].name, "weekly");
        assert_eq!(windows[1].resets_at_ms, Some(1_797_814_800_000.0));
        assert_eq!(windows[1].status, Some(WindowStatus::Rejected));
        let no_percent = map(&[("x-codex-primary-window-minutes", "300")]);
        assert_eq!(codex_windows(&no_percent, 0.0).len(), 0);
    }
}
