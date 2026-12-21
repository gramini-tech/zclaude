//! A Google account's windows, counted from the router's ledger against the limits the owner
//! declared (`limits`), because Google reports neither usage nor remaining quota.
//!
//! What counts: the ledger's rows (`<home>/router/ledger.jsonl` and its rotated `.1`) of kind
//! `google` filed under this account and answered with a 2xx. A request Google refused is not
//! counted (the ledger keeps one row per answered request, and a refusal is a verdict the
//! classifier already turned into a penalty). Windows produced, each only when its limit is
//! declared:
//!
//! | name | counts | resets |
//! |---|---|---|
//! | `requestsPerMinute` | requests in the last 60 s | when the oldest of them leaves the minute |
//! | `tokensPerMinute` | prompt tokens (input and cached) in the last 60 s | likewise |
//! | `daily` | requests since Pacific midnight | the next Pacific midnight |
//! | `dailySpend` (metered) | priced spend since Pacific midnight against the daily budget | the next Pacific midnight |
//! | `monthlyCredits` (credits) | priced spend this Pacific month against the monthly credit | the next Pacific month |
//!
//! The credit window ignores rollover: it reads one month's credit against that month's spend,
//! so an account that rolled credit over shows fuller than it is, never emptier.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::limits::{Limits, Plan};
use super::{pacific, prices};
use crate::providers::{Window, WindowSource, WindowStatus};

const MINUTE_MS: i64 = 60_000;
/// A window this full is flagged a warning.
const WARN_AT_PCT: f64 = 85.0;

/// One ledger row, as far as counting needs it.
#[derive(Debug, Clone)]
struct Call {
    at: i64,
    model: String,
    input: u64,
    cached: u64,
    output: u64,
}

impl Call {
    fn cost(&self) -> f64 {
        prices::cost_usd(&self.model, self.input, self.cached, self.output)
    }
}

/// The rows of this account that Google answered, oldest first (the rotated file, then the
/// current one; torn lines skipped).
fn calls(ledger: &Path, account: &str) -> Vec<Call> {
    let mut rotated = ledger.as_os_str().to_owned();
    rotated.push(".1");
    let text: String = [PathBuf::from(rotated), ledger.to_path_buf()]
        .iter()
        .map(|path| std::fs::read_to_string(path).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| {
            row.get("kind").and_then(Value::as_str) == Some("google")
                && row.get("account").and_then(Value::as_str) == Some(account)
                && row
                    .get("status")
                    .and_then(Value::as_u64)
                    .is_some_and(|s| (200..300).contains(&s))
        })
        .filter_map(|row| {
            let count = |key: &str| {
                row.pointer(&format!("/usage/{key}"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            };
            Some(Call {
                at: i64::try_from(row.get("at")?.as_u64()?).ok()?,
                model: row
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                input: count("input"),
                cached: count("cacheRead"),
                output: count("output"),
            })
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)] // counts and milliseconds are far below 2^53
fn window(name: &str, used: f64, limit: f64, resets_at: Option<i64>) -> Window {
    let pct = (used / limit * 100.0).clamp(0.0, 100.0);
    Window {
        name: name.to_owned(),
        pct,
        resets_at_ms: resets_at.map(|at| at as f64),
        critical: pct >= 100.0,
        status: Some(if pct >= 100.0 {
            WindowStatus::Rejected
        } else if pct >= WARN_AT_PCT {
            WindowStatus::Warning
        } else {
            WindowStatus::Allowed
        }),
        binds: Vec::new(),
        source: WindowSource::Counted,
    }
}

/// The account's windows as of `now_ms`, from the ledger at `ledger`.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn counted_windows(ledger: &Path, account: &str, limits: &Value, now_ms: f64) -> Vec<Window> {
    let limits = Limits::from_declared(limits);
    let now = now_ms as i64;
    let rows = calls(ledger, account);
    let mut out = Vec::new();

    let minute: Vec<&Call> = rows
        .iter()
        .filter(|c| c.at > now - MINUTE_MS && c.at <= now)
        .collect();
    let frees_at = minute.iter().map(|c| c.at + MINUTE_MS).min();
    if let Some(limit) = limits.requests_per_minute {
        out.push(window(
            "requestsPerMinute",
            minute.len() as f64,
            limit,
            frees_at,
        ));
    }
    if let Some(limit) = limits.tokens_per_minute {
        let tokens: u64 = minute.iter().map(|c| c.input + c.cached).sum();
        out.push(window("tokensPerMinute", tokens as f64, limit, frees_at));
    }

    let midnight = pacific::next_midnight_ms(now);
    let today: Vec<&Call> = pacific::day_start_ms(now)
        .map(|start| {
            rows.iter()
                .filter(|c| c.at >= start && c.at <= now)
                .collect()
        })
        .unwrap_or_default();
    if let Some(limit) = limits.requests_per_day {
        out.push(window("daily", today.len() as f64, limit, midnight));
    }

    match limits.plan {
        Plan::Free => {}
        Plan::Metered { daily_budget_usd } => {
            let spent: f64 = today.iter().map(|c| c.cost()).sum();
            out.push(window("dailySpend", spent, daily_budget_usd, midnight));
        }
        Plan::Credits { monthly_usd, .. } => {
            let spent: f64 = pacific::month_start_ms(now)
                .map(|start| {
                    rows.iter()
                        .filter(|c| c.at >= start && c.at <= now)
                        .map(Call::cost)
                        .sum()
                })
                .unwrap_or_default();
            out.push(window(
                "monthlyCredits",
                spent,
                monthly_usd,
                pacific::next_month_start_ms(now),
            ));
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)] // fixture instants are far below 2^53
mod tests {
    use super::*;
    use serde_json::json;

    /// 21 Dec 2026, 20:00 UTC: 12:00 PST. Pacific midnight was 08:00 UTC.
    const NOW: i64 = 1_797_883_200_000;

    fn row(
        at: i64,
        account: &str,
        kind: &str,
        status: u16,
        model: &str,
        usage: [u64; 3],
    ) -> String {
        json!({
            "at": at, "klass": "haiku", "kind": kind, "account": account, "model": model,
            "status": status,
            "usage": {"input": usage[0], "output": usage[1], "cacheRead": usage[2], "cacheCreation": 0},
        })
        .to_string()
    }

    fn ledger(rows: &[String]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        std::fs::write(&path, rows.join("\n") + "\n{torn").unwrap();
        (dir, path)
    }

    fn by_name(windows: &[Window], name: &str) -> Window {
        windows.iter().find(|w| w.name == name).cloned().unwrap()
    }

    #[test]
    fn a_free_account_counts_requests_per_minute_and_per_day_from_its_own_rows() {
        let midnight = pacific::day_start_ms(NOW).unwrap();
        let rows = [
            // Yesterday evening Pacific: not in today.
            row(
                midnight - 1000,
                "g1",
                "google",
                200,
                "gemini-3-flash",
                [10, 10, 0],
            ),
            // Earlier today.
            row(
                midnight + 5000,
                "g1",
                "google",
                200,
                "gemini-3-flash",
                [10, 10, 0],
            ),
            // In the last minute: three of them, one with tokens.
            row(
                NOW - 50_000,
                "g1",
                "google",
                200,
                "gemini-3-flash",
                [1000, 10, 500],
            ),
            row(
                NOW - 20_000,
                "g1",
                "google",
                200,
                "gemini-3-flash",
                [10, 10, 0],
            ),
            row(
                NOW - 1000,
                "g1",
                "google",
                200,
                "gemini-3-flash",
                [10, 10, 0],
            ),
            // Not counted: another account, another kind, a refusal, the future.
            row(
                NOW - 1000,
                "g2",
                "google",
                200,
                "gemini-3-flash",
                [10, 10, 0],
            ),
            row(NOW - 1000, "g1", "zai", 200, "glm-5.4", [10, 10, 0]),
            row(NOW - 1000, "g1", "google", 429, "gemini-3-flash", [0, 0, 0]),
            row(
                NOW + 5000,
                "g1",
                "google",
                200,
                "gemini-3-flash",
                [10, 10, 0],
            ),
        ];
        let (_dir, path) = ledger(&rows);
        let limits = json!({"plan": "free", "requestsPerMinute": 10, "requestsPerDay": 20, "tokensPerMinute": 4000});
        let windows = counted_windows(&path, "g1", &limits, NOW as f64);
        let names: Vec<&str> = windows.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(
            names,
            ["requestsPerMinute", "tokensPerMinute", "daily"],
            "a free plan has no spend window"
        );
        let minute = by_name(&windows, "requestsPerMinute");
        assert!((minute.pct - 30.0).abs() < 1e-9, "{minute:?}");
        assert_eq!(minute.source, WindowSource::Counted);
        assert_eq!(
            minute.resets_at_ms,
            Some((NOW - 50_000 + 60_000) as f64),
            "the oldest call of the minute leaves first"
        );
        let tokens = by_name(&windows, "tokensPerMinute");
        assert!(
            (tokens.pct - (1500.0 + 20.0) / 4000.0 * 100.0).abs() < 1e-9,
            "{tokens:?}"
        );
        let day = by_name(&windows, "daily");
        assert!((day.pct - 20.0).abs() < 1e-9, "4 of 20: {day:?}");
        assert_eq!(
            day.resets_at_ms,
            Some(pacific::next_midnight_ms(NOW).unwrap() as f64)
        );
    }

    #[test]
    fn a_full_window_is_rejected_and_critical() {
        let rows: Vec<String> = (0..10)
            .map(|i| {
                row(
                    NOW - i * 1000,
                    "g1",
                    "google",
                    200,
                    "gemini-3-flash",
                    [1, 1, 0],
                )
            })
            .collect();
        let (_dir, path) = ledger(&rows);
        let windows = counted_windows(
            &path,
            "g1",
            &json!({"plan": "free", "requestsPerMinute": 10}),
            NOW as f64,
        );
        let minute = by_name(&windows, "requestsPerMinute");
        assert!(minute.critical && minute.status == Some(WindowStatus::Rejected));
        assert!((minute.pct - 100.0).abs() < f64::EPSILON);
    }

    #[test]
    fn credits_are_spent_against_the_monthly_credit_priced_from_the_table() {
        let month = pacific::month_start_ms(NOW).unwrap();
        let rows = [
            // 1M input and 1M output on Hydrogen: 1.50 + 7.50 = 9.00, early in the month.
            row(
                month + 1000,
                "g1",
                "google",
                200,
                "gemini-4-hydrogen",
                [1_000_000, 1_000_000, 0],
            ),
            // Last month: not counted.
            row(
                month - 1000,
                "g1",
                "google",
                200,
                "gemini-4-hydrogen",
                [1_000_000, 1_000_000, 0],
            ),
        ];
        let (_dir, path) = ledger(&rows);
        let limits = json!({"plan": "credits", "monthlyUsd": 10, "rolloverMonths": 12});
        let windows = counted_windows(&path, "g1", &limits, NOW as f64);
        assert_eq!(windows.len(), 1, "no rate limit was declared: {windows:?}");
        let credits = &windows[0];
        assert_eq!(credits.name, "monthlyCredits");
        assert!((credits.pct - 90.0).abs() < 1e-9, "{credits:?}");
        assert_eq!(
            credits.resets_at_ms,
            Some(pacific::next_month_start_ms(NOW).unwrap() as f64)
        );
    }

    #[test]
    fn a_metered_account_spends_a_pacific_day_against_its_budget() {
        let midnight = pacific::day_start_ms(NOW).unwrap();
        let rows = [
            // 1M cached on 3.1 Pro: 0.20; 100k output on 3.1 Pro: 1.20. Today.
            row(
                midnight + 1000,
                "g1",
                "google",
                200,
                "gemini-3.1-pro-preview",
                [0, 100_000, 1_000_000],
            ),
            row(
                midnight - 1000,
                "g1",
                "google",
                200,
                "gemini-3.1-pro-preview",
                [0, 100_000, 1_000_000],
            ),
        ];
        let (_dir, path) = ledger(&rows);
        let windows = counted_windows(
            &path,
            "g1",
            &json!({"plan": "metered", "dailyBudgetUsd": 2.0}),
            NOW as f64,
        );
        let spend = by_name(&windows, "dailySpend");
        assert!((spend.pct - 70.0).abs() < 1e-9, "{spend:?}");
        assert_eq!(spend.status, Some(WindowStatus::Allowed));
    }

    #[test]
    fn a_missing_ledger_is_empty_windows_not_a_failure() {
        let windows = counted_windows(
            Path::new("/nonexistent/ledger.jsonl"),
            "g1",
            &json!({"plan": "free", "requestsPerDay": 5}),
            NOW as f64,
        );
        assert_eq!(windows.len(), 1);
        assert!(windows[0].pct.abs() < f64::EPSILON);
    }
}
