//! How many five-hour windows each account's weekly budget holds, learned from its own quota
//! readings. The ranking turns weekly room into the time a five-hour-limited plan needs to
//! deliver it (`rank::deadline`); a fixed prior (`rank::WINDOWS_PER_WEEK`) is right for no
//! plan in particular. Between two readings inside the same windows (both resets unchanged)
//! the five-hour and weekly percentages each rise; their summed rises give the ratio. Sums
//! telescope inside a window, so header rounding costs at most a point per window.

use std::collections::HashMap;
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

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Sums {
    five: f64,
    weekly: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct Reading {
    five: f64,
    weekly: f64,
    five_resets: String,
    weekly_resets: String,
}

#[derive(Debug, Default)]
pub struct Pace {
    sums: HashMap<String, Sums>,
    last: HashMap<String, Reading>,
    dirty: bool,
}

impl Pace {
    /// Fold one reading of account `key` in (every reading, before any throttle).
    pub fn learn(&mut self, key: &str, observed: &Observed) {
        let (Some(five), Some(weekly)) = (&observed.five_hour, &observed.weekly) else {
            return;
        };
        let (Some(five_resets), Some(weekly_resets)) = (&five.resets_at, &weekly.resets_at) else {
            return;
        };
        let now = Reading {
            five: five.pct,
            weekly: weekly.pct,
            five_resets: five_resets.clone(),
            weekly_resets: weekly_resets.clone(),
        };
        let Some(before) = self.last.insert(key.to_owned(), now.clone()) else {
            return;
        };
        if before.five_resets != now.five_resets || before.weekly_resets != now.weekly_resets {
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
        self.dirty = true;
    }

    /// The account's five-hour windows per weekly budget, once enough has been seen.
    #[must_use]
    pub fn windows_per_week(&self, key: &str) -> Option<f64> {
        self.sums
            .get(key)
            .filter(|s| s.weekly >= ENOUGH)
            .map(|s| (s.five / s.weekly).clamp(LEAST, MOST))
    }

    /// The sums a previous daemon saved (`router/pace.json`; a missing or torn file is empty).
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let sums = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(key, value)| {
                let five = value.get("five").and_then(Value::as_f64)?;
                let weekly = value.get("weekly").and_then(Value::as_f64)?;
                (five >= 0.0 && weekly >= 0.0).then_some((key, Sums { five, weekly }))
            })
            .collect();
        Self {
            sums,
            ..Self::default()
        }
    }

    /// Write the sums when they changed (atomic, 0600).
    pub fn save(&mut self, path: &Path) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let out: Map<String, Value> = self
            .sums
            .iter()
            .map(|(key, s)| (key.clone(), json!({ "five": s.five, "weekly": s.weekly })))
            .collect();
        if let Err(error) =
            crate::model::store::write_text_atomic(path, &Value::Object(out).to_string(), 0o600)
        {
            tracing::debug!(%error, "pace not saved");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::usage::ObservedWindow;

    fn reading(five: f64, weekly: f64, window: &str) -> Observed {
        Observed {
            five_hour: Some(ObservedWindow {
                pct: five,
                resets_at: Some(window.into()),
            }),
            weekly: Some(ObservedWindow {
                pct: weekly,
                resets_at: Some("week".into()),
            }),
            fetched_at_ms: 0.0,
        }
    }

    #[test]
    fn learns_the_ratio_inside_windows_and_skips_a_reset() {
        let mut pace = Pace::default();
        // A Pro-like plan: a full five-hour window is 12.5 weekly points (8 windows a week).
        for (five, weekly) in [(0.0, 10.0), (20.0, 12.5)] {
            pace.learn("a", &reading(five, weekly, "w1"));
        }
        assert_eq!(
            pace.windows_per_week("a"),
            None,
            "five weekly points not yet seen"
        );
        // A new window, already at 40% when first seen: the rise across the reset is not counted.
        for (five, weekly) in [(40.0, 17.5), (80.0, 22.5)] {
            pace.learn("a", &reading(five, weekly, "w2"));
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
            pace.learn("a", &reading(five, weekly, "w"));
            five += 8.0;
            weekly += 1.0;
        }
        assert_eq!(pace.windows_per_week("a"), Some(8.0));
        // Now each window is a quarter of the week (4 windows): the old sums fade by halving.
        for _ in 0..200 {
            pace.learn("a", &reading(five, weekly, "w"));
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
}
