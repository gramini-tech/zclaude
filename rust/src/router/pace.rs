//! What the ranking learns from the daemon's own traffic (`router/pace.json`):
//! - how many five-hour windows each account's weekly budget holds, from its quota readings.
//!   The ranking turns weekly room into the time a five-hour-limited plan needs to deliver
//!   it (`rank::deadline`); a fixed prior (`rank::WINDOWS_PER_WEEK`) is right for no plan in
//!   particular. Between two readings inside the same windows (both resets unchanged) the
//!   five-hour and weekly percentages each rise; their summed rises give the ratio. Sums
//!   telescope inside a window, so header rounding costs at most a point per window.
//! - how many weekly points a minute of work costs on each account (its burn), from the same
//!   rises over the minutes that had work routed to it between the two readings;
//! - the share of the last week's minutes that had any work in them (the duty).
//!
//! Burn and duty turn an account's weekly room into the hours of the person's working time it
//! takes to spend it (`rank::pool_latest_start`).

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::model::usage::Observed;

/// Where the daemon keeps what it learned.
#[must_use]
pub fn file(home: &crate::model::paths::Home) -> std::path::PathBuf {
    home.router_dir().join("pace.json")
}

/// Weekly points seen before the learned ratio replaces the prior.
pub const ENOUGH: f64 = 5.0;
/// Weekly points kept: past this both sums halve, so a plan change shows within a week or two.
const HORIZON: f64 = 50.0;
/// What a ratio may be: a weekly budget holds at least one window, and no plan holds forty.
const LEAST: f64 = 1.0;
const MOST: f64 = 40.0;
/// Minutes of work on an account before its burn is trusted.
pub const BURN_ENOUGH: f64 = 30.0;
/// The duty is the share of the last week; it is trusted once a day has been watched.
const WEEK: u64 = 7 * 24 * 60;
const DAY: u64 = 24 * 60;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Sums {
    five: f64,
    weekly: f64,
    /// Weekly points risen over `minutes` minutes of work routed to the account.
    points: f64,
    minutes: f64,
}

/// Minutes of work on an account since its last reading.
#[derive(Debug, Clone, Copy, Default)]
struct Pending {
    minutes: f64,
    last: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
struct Reading {
    five: f64,
    weekly: f64,
    five_resets: f64,
    weekly_resets: f64,
}

#[derive(Debug, Default)]
pub struct Pace {
    sums: HashMap<String, Sums>,
    last: HashMap<String, Reading>,
    pending: HashMap<String, Pending>,
    /// Minutes (since the epoch) that had work, the last week's, oldest first.
    active: VecDeque<u64>,
    /// The first minute watched.
    since: Option<u64>,
    dirty: bool,
}

impl Pace {
    /// Work went to account `key` at `now_ms`: count the minute for the account and the pool.
    pub fn worked(&mut self, key: &str, now_ms: u64) {
        let minute = now_ms / 60_000;
        self.since.get_or_insert(minute);
        if self.active.back().is_none_or(|last| *last < minute) {
            self.active.push_back(minute);
            while self.active.front().is_some_and(|m| *m + WEEK <= minute) {
                self.active.pop_front();
            }
            self.dirty = true;
        }
        let pending = self.pending.entry(key.to_owned()).or_default();
        if pending.last != Some(minute) {
            pending.last = Some(minute);
            pending.minutes += 1.0;
        }
    }

    /// A response on account `key` at `now_ms` carried this reading: count its minute of
    /// work, then fold the reading in.
    pub fn learn_worked(&mut self, key: &str, now_ms: u64, observed: &Observed) {
        self.worked(key, now_ms);
        self.learn(key, observed);
    }

    /// Fold one reading of account `key` in (every reading, before any throttle).
    pub fn learn(&mut self, key: &str, observed: &Observed) {
        let (Some(five), Some(weekly)) = (&observed.five_hour, &observed.weekly) else {
            return;
        };
        let (Some(five_resets), Some(weekly_resets)) = (five.resets_at_ms, weekly.resets_at_ms)
        else {
            return;
        };
        let worked = self
            .pending
            .get_mut(key)
            .map_or(0.0, |p| std::mem::take(&mut p.minutes));
        let now = Reading {
            five: five.pct,
            weekly: weekly.pct,
            five_resets,
            weekly_resets,
        };
        let Some(before) = self.last.insert(key.to_owned(), now.clone()) else {
            return;
        };
        let moved = |before: f64, now: f64| before.total_cmp(&now).is_ne();
        if moved(before.five_resets, now.five_resets)
            || moved(before.weekly_resets, now.weekly_resets)
        {
            return;
        }
        let (rise_five, rise_weekly) = (now.five - before.five, now.weekly - before.weekly);
        if rise_five < 0.0 || rise_weekly < 0.0 || (rise_five == 0.0 && rise_weekly == 0.0) {
            return;
        }
        let sums = self.sums.entry(key.to_owned()).or_default();
        sums.five += rise_five;
        sums.weekly += rise_weekly;
        if sums.weekly > HORIZON {
            sums.five /= 2.0;
            sums.weekly /= 2.0;
        }
        if worked > 0.0 {
            sums.points += rise_weekly;
            sums.minutes += worked;
            if sums.points > HORIZON {
                sums.points /= 2.0;
                sums.minutes /= 2.0;
            }
        }
        self.dirty = true;
    }

    /// Weekly points a minute of work costs on the account, once enough minutes were seen.
    #[must_use]
    pub fn burn(&self, key: &str) -> Option<f64> {
        self.sums
            .get(key)
            .filter(|s| s.minutes >= BURN_ENOUGH && s.points > 0.0)
            .map(|s| s.points / s.minutes)
    }

    /// The share of the last week's minutes (or of the minutes watched, when fewer) that had
    /// work, once a day has been watched.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn duty(&self, now_ms: u64) -> Option<f64> {
        let minute = now_ms / 60_000;
        let watched = minute.checked_sub(self.since?)? + 1;
        if watched < DAY {
            return None;
        }
        let span = watched.min(WEEK);
        let worked = self.active.iter().filter(|m| **m + span > minute).count();
        Some((worked as f64 / span as f64).clamp(0.0, 1.0))
    }

    /// The account's five-hour windows per weekly budget, once enough has been seen.
    #[must_use]
    pub fn windows_per_week(&self, key: &str) -> Option<f64> {
        self.sums
            .get(key)
            .filter(|s| s.weekly >= ENOUGH)
            .map(|s| (s.five / s.weekly).clamp(LEAST, MOST))
    }

    /// What a previous daemon saved (`router/pace.json`; a missing or torn file is empty).
    /// The file is `{"accounts": {key: sums}, "active": [[first minute, count], ...],
    /// "since": minute}`; a 0.7.0 file (the accounts map alone) still loads.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let saved = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok())
            .unwrap_or_default();
        let accounts = match saved.get("accounts") {
            Some(Value::Object(accounts)) => accounts.clone(),
            _ => saved.clone(),
        };
        let number = |value: &Value, name: &str| value.get(name).and_then(Value::as_f64);
        let sums = accounts
            .into_iter()
            .filter_map(|(key, value)| {
                let five = number(&value, "five")?;
                let weekly = number(&value, "weekly")?;
                let points = number(&value, "points").unwrap_or(0.0);
                let minutes = number(&value, "minutes").unwrap_or(0.0);
                [five, weekly, points, minutes]
                    .iter()
                    .all(|n| *n >= 0.0)
                    .then_some((
                        key,
                        Sums {
                            five,
                            weekly,
                            points,
                            minutes,
                        },
                    ))
            })
            .collect();
        let mut active = VecDeque::new();
        for run in saved
            .get("active")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (Some(first), Some(count)) = (
                run.get(0).and_then(Value::as_u64),
                run.get(1).and_then(Value::as_u64),
            ) else {
                continue;
            };
            for minute in first..first.saturating_add(count.min(WEEK)) {
                if active.back().is_none_or(|last| *last < minute) {
                    active.push_back(minute);
                }
            }
        }
        Self {
            sums,
            active,
            since: saved.get("since").and_then(Value::as_u64),
            ..Self::default()
        }
    }

    /// The active minutes as runs of consecutive minutes.
    fn runs(&self) -> Vec<Value> {
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for minute in &self.active {
            match runs.last_mut() {
                Some((first, count)) if *first + *count == *minute => *count += 1,
                _ => runs.push((*minute, 1)),
            }
        }
        runs.into_iter()
            .map(|(first, count)| json!([first, count]))
            .collect()
    }

    /// Write the sums when they changed (atomic, 0600).
    pub fn save(&mut self, path: &Path) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let accounts: Map<String, Value> = self
            .sums
            .iter()
            .map(|(key, s)| {
                (
                    key.clone(),
                    json!({ "five": s.five, "weekly": s.weekly, "points": s.points, "minutes": s.minutes }),
                )
            })
            .collect();
        let out = json!({ "accounts": accounts, "active": self.runs(), "since": self.since });
        if let Err(error) = crate::model::store::write_text_atomic(path, &out.to_string(), 0o600) {
            tracing::debug!(%error, "pace not saved");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::usage::ObservedWindow;

    /// The weekly reset every reading here shares; `window` is the five-hour one.
    const WEEK_RESET: f64 = 9.0;

    fn reading(five: f64, weekly: f64, window: f64) -> Observed {
        Observed {
            five_hour: Some(ObservedWindow {
                pct: five,
                resets_at_ms: Some(window),
                status: None,
            }),
            weekly: Some(ObservedWindow {
                pct: weekly,
                resets_at_ms: Some(WEEK_RESET),
                status: None,
            }),
            overage: false,
            fetched_at_ms: 0.0,
        }
    }

    #[test]
    fn learns_the_ratio_inside_windows_and_skips_a_reset() {
        let mut pace = Pace::default();
        // A Pro-like plan: a full five-hour window is 12.5 weekly points (8 windows a week).
        for (five, weekly) in [(0.0, 10.0), (20.0, 12.5)] {
            pace.learn("a", &reading(five, weekly, 1.0));
        }
        assert_eq!(
            pace.windows_per_week("a"),
            None,
            "five weekly points not yet seen"
        );
        // A new window, already at 40% when first seen: the rise across the reset is not counted.
        for (five, weekly) in [(40.0, 17.5), (80.0, 22.5)] {
            pace.learn("a", &reading(five, weekly, 2.0));
        }
        assert_eq!(pace.windows_per_week("a"), Some(8.0));
        assert_eq!(pace.windows_per_week("b"), None);
    }

    #[test]
    fn follows_a_plan_change_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("router/pace.json");
        let mut pace = Pace::default();
        let mut five = 0.0;
        let mut weekly = 0.0;
        for _ in 0..30 {
            pace.learn("a", &reading(five, weekly, 1.0));
            five += 8.0;
            weekly += 1.0;
        }
        assert_eq!(pace.windows_per_week("a"), Some(8.0));
        // Now each window is a quarter of the week (4 windows): the old sums fade by halving.
        for _ in 0..200 {
            pace.learn("a", &reading(five, weekly, 1.0));
            five += 4.0;
            weekly += 1.0;
        }
        let learned = pace.windows_per_week("a").unwrap();
        assert!((learned - 4.0).abs() < 0.1, "{learned}");
        pace.save(&saved);
        let again = Pace::load(&saved);
        assert_eq!(again.windows_per_week("a"), Some(learned));
        assert_eq!(
            Pace::load(&dir.path().join("none.json")).windows_per_week("a"),
            None
        );
    }

    #[test]
    fn learns_the_burn_from_the_minutes_worked_between_readings() {
        let mut pace = Pace::default();
        let minute = 60_000;
        pace.learn_worked("a", 0, &reading(0.0, 10.0, 1.0));
        let mut weekly = 10.0;
        for round in 1..=5u64 {
            for m in 0..10 {
                // Two requests in one minute count once.
                pace.worked("a", (round * 100 + m) * minute);
                pace.worked("a", (round * 100 + m) * minute + 30_000);
            }
            weekly += 2.0;
            pace.learn("a", &reading(0.0, weekly, 1.0));
            if round == 2 {
                assert_eq!(pace.burn("a"), None, "20 minutes are not yet enough");
            }
        }
        assert_eq!(pace.burn("a"), Some(0.2), "10 points over 50 minutes");
        assert_eq!(pace.burn("b"), None);
    }

    #[test]
    fn the_duty_is_the_share_of_the_last_week_with_work_once_a_day_was_watched() {
        let minute = 60_000;
        let mut pace = Pace::default();
        for m in 0..60 {
            pace.worked("a", m * minute);
        }
        assert_eq!(pace.duty(600 * minute), None, "less than a day watched");
        assert_eq!(
            pace.duty(2 * DAY * minute - minute),
            Some(60.0 / f64::from(2 * 1440_u32))
        );
        // Past a week, only the last week counts.
        pace.worked("a", 10 * DAY * minute);
        let duty = pace.duty(10 * DAY * minute).unwrap();
        assert!((duty - 1.0 / 10_080.0).abs() < 1e-12, "{duty}");
    }

    #[test]
    fn the_pace_survives_a_restart_and_a_0_7_0_file_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("router/pace.json");
        let minute = 60_000;
        let mut pace = Pace::default();
        pace.learn_worked("a", 0, &reading(0.0, 0.0, 1.0));
        for m in 1..=40 {
            pace.worked("a", m * minute);
        }
        pace.learn("a", &reading(40.0, 5.0, 1.0));
        pace.save(&saved);
        let again = Pace::load(&saved);
        assert_eq!(again.burn("a"), pace.burn("a"));
        assert_eq!(again.windows_per_week("a"), Some(8.0));
        assert_eq!(again.duty(2 * DAY * minute), pace.duty(2 * DAY * minute));
        assert!(again.duty(2 * DAY * minute).is_some());
        let old = dir.path().join("old.json");
        std::fs::write(&old, r#"{"acct":{"five":40,"weekly":5}}"#).unwrap();
        let old = Pace::load(&old);
        assert_eq!(old.windows_per_week("acct"), Some(8.0));
        assert_eq!(old.burn("acct"), None);
        assert_eq!(old.duty(2 * DAY * minute), None);
    }
}
