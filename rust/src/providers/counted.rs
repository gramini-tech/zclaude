//! The windows of an account whose provider reports neither usage nor what is left, counted from
//! the router's ledger against the limits the owner declared ([`super::limits`]) and priced by
//! its provider's prices. Days and months are Google's, which end at Pacific midnight, for all.
//!
//! What counts: the ledger's rows (`<home>/router/ledger/`, one file a day) of the
//! provider's kind filed under this account and answered with a 2xx. A request that was refused is
//! not counted (the ledger keeps one row per answered request, and a refusal is a verdict the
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

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use super::limits::{Limits, Plan};
use super::pacific;
use crate::providers::{ProviderId, Window, WindowSource, WindowStatus};
use crate::router::ledger::Follower;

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

/// What one call of a model costs in US dollars, by its input, cached input and output tokens.
pub type Price<'a> = &'a dyn Fn(&str, u64, u64, u64) -> f64;

/// An account as its ledger rows name it.
#[derive(Debug, Clone, Copy)]
pub struct Counted<'a> {
    pub provider: ProviderId,
    pub account: &'a str,
}

/// What was answered this Pacific month by the accounts that are counted, read once and from then
/// on only as the ledger grows.
#[derive(Debug, Default)]
pub struct Counter {
    ledger: Follower,
    /// When the month began.
    since: i64,
    /// By the provider's kind and the account.
    calls: HashMap<(String, String), Vec<Call>>,
}

impl Counter {
    fn read_on(&mut self, home: &Path, now: i64) {
        // A minute may reach back into the last month.
        let since = pacific::month_start_ms(now).unwrap_or(now) - MINUTE_MS;
        if since != self.since {
            *self = Self {
                since,
                ..Self::default()
            };
        }
        let since = u64::try_from(since).unwrap_or(0);
        // Those two say themselves how full they are, and have nearly all the rows.
        let theirs = [ProviderId::Anthropic, ProviderId::Zai];
        let theirs = theirs.map(|provider| format!("\"kind\":\"{provider}\""));
        let rows = self.ledger.rows(home, since, |line| {
            !theirs.iter().any(|kind| line.contains(kind.as_str()))
        });
        for row in &rows {
            let word = |key: &str| Some(row.get(key)?.as_str()?.to_owned());
            let status = row.get("status").and_then(Value::as_u64);
            if let (Some(kind), Some(account), Some(200..300)) =
                (word("kind"), word("account"), status)
                && let Some(call) = call_of(row)
            {
                self.calls.entry((kind, account)).or_default().push(call);
            }
        }
    }

    /// The account's windows as of `now_ms`, from the ledger of this home.
    #[allow(clippy::cast_possible_truncation)]
    pub fn windows(
        &mut self,
        home: &Path,
        of: Counted<'_>,
        limits: Limits,
        price: Price<'_>,
        now_ms: f64,
    ) -> Vec<Window> {
        let now = now_ms as i64;
        self.read_on(home, now);
        let key = (of.provider.as_str().to_owned(), of.account.to_owned());
        let rows = self.calls.get(&key).map_or(&[][..], Vec::as_slice);
        windows_from(rows, limits, price, now)
    }
}

fn call_of(row: &Value) -> Option<Call> {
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
}

#[allow(clippy::cast_precision_loss)] // counts and milliseconds are far below 2^53
fn window(name: &str, used: f64, limit: f64, resets_at: Option<i64>) -> Window {
    // A limit of nothing (a metered account that states no budget) is always full.
    let pct = if limit > 0.0 {
        (used / limit * 100.0).clamp(0.0, 100.0)
    } else {
        100.0
    };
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

#[allow(clippy::cast_precision_loss)]
fn windows_from(rows: &[Call], limits: Limits, price: Price<'_>, now: i64) -> Vec<Window> {
    let cost = |c: &Call| price(&c.model, c.input, c.cached, c.output);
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
        Plan::Free | Plan::Subscription => {}
        Plan::Metered { daily_budget_usd } => {
            let spent: f64 = today.iter().map(|c| cost(c)).sum();
            out.push(window("dailySpend", spent, daily_budget_usd, midnight));
        }
        Plan::Credits { monthly_usd, .. } => {
            let spent: f64 = pacific::month_start_ms(now)
                .map(|start| {
                    rows.iter()
                        .filter(|c| c.at >= start && c.at <= now)
                        .map(cost)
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
    use crate::router::ledger::path_of;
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

    fn ledger(rows: &[String]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let path = path_of(dir.path(), NOW as u64);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, rows.join("\n") + "\n{torn").unwrap();
        dir
    }

    /// The windows of the Google account `g1`, at Google's prices.
    fn windows_of(home: &Path, limits: &Value) -> Vec<Window> {
        let of = Counted {
            provider: ProviderId::Google,
            account: "g1",
        };
        let limits = Limits::from_declared(limits, Plan::Free);
        let price = crate::providers::google::prices::cost_usd;
        Counter::default().windows(home, of, limits, &price, NOW as f64)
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
        let home = ledger(&rows);
        let limits = json!({"plan": "free", "requestsPerMinute": 10, "requestsPerDay": 20, "tokensPerMinute": 4000});
        let windows = windows_of(home.path(), &limits);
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
        let home = ledger(&rows);
        let windows = windows_of(
            home.path(),
            &json!({"plan": "free", "requestsPerMinute": 10}),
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
        let home = ledger(&rows);
        let limits = json!({"plan": "credits", "monthlyUsd": 10, "rolloverMonths": 12});
        let windows = windows_of(home.path(), &limits);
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
        let home = ledger(&rows);
        let windows = windows_of(
            home.path(),
            &json!({"plan": "metered", "dailyBudgetUsd": 2.0}),
        );
        let spend = by_name(&windows, "dailySpend");
        assert!((spend.pct - 70.0).abs() < 1e-9, "{spend:?}");
        assert_eq!(spend.status, Some(WindowStatus::Allowed));
    }

    #[test]
    fn a_counter_goes_on_where_it_was_and_starts_again_with_the_month() {
        let mut counter = Counter::default();
        let call = |at: i64| row(at, "g1", "google", 200, "gemini-3-flash", [1, 1, 0]) + "\n";
        let home = tempfile::tempdir().unwrap();
        let mut asked = |at: i64| {
            use std::io::Write as _;
            let path = path_of(home.path(), at.cast_unsigned());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path);
            file.unwrap().write_all(call(at).as_bytes()).unwrap();
            let of = Counted {
                provider: ProviderId::Google,
                account: "g1",
            };
            let limits = Limits::from_declared(&json!({"requestsPerDay": 10}), Plan::Free);
            let price = crate::providers::google::prices::cost_usd;
            let day = counter.windows(home.path(), of, limits, &price, at as f64)[0].clone();
            (day.pct, counter.calls.values().map(Vec::len).sum::<usize>())
        };
        assert_eq!(asked(NOW), (10.0, 1));
        assert_eq!(asked(NOW + 1000), (20.0, 2));
        let next = pacific::next_month_start_ms(NOW).unwrap();
        assert_eq!(asked(next + 90_000), (10.0, 1));
    }

    #[test]
    fn a_missing_ledger_is_empty_windows_not_a_failure() {
        let windows = windows_of(
            Path::new("/nonexistent"),
            &json!({"plan": "free", "requestsPerDay": 5}),
        );
        assert_eq!(windows.len(), 1);
        assert!(windows[0].pct.abs() < f64::EPSILON);
    }
}
