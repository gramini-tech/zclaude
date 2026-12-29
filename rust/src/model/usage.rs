//! `usage.json`: the usage cache the picker, the router and VS Code share
//! (src/usage/index.js, formats spec 2.10). Entries stay opaque JSON, kept in
//! their order, because Node writes fields this side never reads (scoped
//! limits, credits); the router reads typed views of the windows it ranks by,
//! and folds quota headers into an entry exactly as Node's `observeUsage`.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::model::js;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::model::store::{self, Read};

pub const CACHE_VERSION: u64 = 2;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageCache {
    /// Keyed `<accountUuid>/<orgUuid>`, `zai:<profile>`, `local:<profile>` or `slot:<name>`.
    pub accounts: Map<String, Value>,
    /// The machine-wide 429 pause, epoch ms.
    pub backoff_until: f64,
    pub buckets: Map<String, Value>,
    pub claims: Map<String, Value>,
}

/// One usage window as the router ranks by it. The cache holds `resetsAt` as epoch ms, whichever
/// way the reading came (Node filed one from reply headers as an ISO string, which the extension
/// could not draw: an account in use showed no reset time).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// 0 to 100.
    pub pct: f64,
    pub resets_at_ms: Option<f64>,
}

/// One window as the quota headers give it: a percentage and, when the reset
/// header came, its time in epoch ms.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ObservedWindow {
    pub pct: f64,
    pub resets_at_ms: Option<f64>,
    /// The provider's own word for the window, read before its percentage: a window can be
    /// refused at a low utilization.
    pub status: Option<crate::providers::WindowStatus>,
}

/// What a response's quota headers said, ready to fold in (Node's `readQuotaHeaders`).
#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    pub five_hour: Option<ObservedWindow>,
    pub weekly: Option<ObservedWindow>,
    /// The reply was billed to extra-usage credits (the account is past its plan's limits).
    pub overage: bool,
    pub fetched_at_ms: f64,
}

impl UsageCache {
    /// Node's `readCache`: anything but a version-2 file reads as blank.
    #[must_use]
    pub fn read(path: &Path) -> Self {
        let Read::Json(value) = store::read_json(path) else {
            return Self::default();
        };
        #[allow(clippy::float_cmp, clippy::cast_precision_loss)]
        if value.get("version").and_then(Value::as_f64) != Some(CACHE_VERSION as f64) {
            return Self::default();
        }
        let object = |field: &str| {
            value
                .get(field)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        Self {
            accounts: object("accounts"),
            // `Number(x) || 0`: NaN and missing are 0.
            backoff_until: value
                .get("backoffUntil")
                .and_then(js::number)
                .filter(|n| !n.is_nan())
                .unwrap_or(0.0),
            buckets: object("buckets"),
            claims: object("claims"),
        }
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "version": CACHE_VERSION,
            "accounts": self.accounts,
            "backoffUntil": js::number_value(self.backoff_until),
            "buckets": self.buckets,
            "claims": self.claims,
        })
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        store::write_json_atomic(path, &self.to_value(), 0o600)
    }

    /// The machine's readings, as they hold at `now_ms`.
    #[must_use]
    pub fn now(home: &Home, now_ms: f64) -> Self {
        Self::read(&home.usage()).held_at(now_ms)
    }

    /// The readings as they hold at `now_ms`. A window that has reset since it was read is empty and
    /// not running: an account with its week used up is not asked again before that week ends, so
    /// its last five-hour figure outlives the five hours by days.
    #[must_use]
    fn held_at(mut self, now_ms: f64) -> Self {
        for entry in self.accounts.values_mut().filter_map(Value::as_object_mut) {
            for name in ["fiveHour", "weekly"] {
                if let Some(window) = entry.get_mut(name) {
                    empty_if_reset(window, now_ms);
                }
            }
            for scoped in entry
                .get_mut("scoped")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                empty_if_reset(scoped, now_ms);
            }
        }
        self
    }

    /// The window an entry holds (`fiveHour` or `weekly`), if any.
    #[must_use]
    pub fn window(&self, key: &str, which: &str) -> Option<Window> {
        let window = self.accounts.get(key)?.get(which)?;
        Some(Window {
            pct: window.get("pct").and_then(Value::as_f64)?,
            resets_at_ms: window.get("resetsAt").and_then(Value::as_f64),
        })
    }

    /// An entry's state (`ok`, `stale`, `unauthorized`, ...).
    #[must_use]
    pub fn state(&self, key: &str) -> Option<&str> {
        self.accounts.get(key)?.get("state").and_then(Value::as_str)
    }
}

/// Empties a window whose reset has passed: nothing used, no reset ahead, and neither the
/// provider's word for it nor its warning, which spoke of the window that ended.
fn empty_if_reset(window: &mut Value, now_ms: f64) {
    let resets = window.get("resetsAt").and_then(Value::as_f64);
    if resets.is_none_or(|at| at > now_ms) {
        return;
    }
    if let Some(window) = window.as_object_mut() {
        window.insert("pct".into(), 0.into());
        window.insert("resetsAt".into(), Value::Null);
        window.remove("status");
        window.remove("severity");
    }
}

/// Node's `mergeWindow`: the fresher percentage, the reset time only the endpoint knows.
fn merge_window(fresh: Option<&ObservedWindow>, kept: Option<&Value>) -> Value {
    let Some(fresh) = fresh else {
        return kept.cloned().unwrap_or(Value::Null);
    };
    // `fresh.resetsAt ?? kept?.resetsAt ?? null`
    let resets = fresh
        .resets_at_ms
        .map(js::number_value)
        .or_else(|| {
            kept.and_then(|k| k.get("resetsAt"))
                .filter(|v| !v.is_null())
                .cloned()
        })
        .unwrap_or(Value::Null);
    let mut window = Map::new();
    window.insert("pct".into(), js::number_value(fresh.pct));
    window.insert("resetsAt".into(), resets);
    if let Some(status) = fresh.status {
        window.insert("status".into(), status.as_str().into());
    }
    Value::Object(window)
}

/// Node's `mergeObserved`: the previous entry with the header reading folded
/// in, never replaced (scoped limits and credits stay; keys keep their place).
#[must_use]
pub fn merge_observed(previous: &Map<String, Value>, observed: &Observed) -> Map<String, Value> {
    let mut out = previous.clone();
    let five = merge_window(observed.five_hour.as_ref(), previous.get("fiveHour"));
    let week = merge_window(observed.weekly.as_ref(), previous.get("weekly"));
    out.insert("state".into(), "ok".into());
    out.insert("fiveHour".into(), five);
    out.insert("weekly".into(), week);
    out.insert(
        "scoped".into(),
        previous
            .get("scoped")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    out.insert(
        "credits".into(),
        previous.get("credits").cloned().unwrap_or(Value::Null),
    );
    out.insert("fetchedAt".into(), js::number_value(observed.fetched_at_ms));
    if observed.overage {
        out.insert("overage".into(), true.into());
    } else {
        out.remove("overage");
    }
    out.insert("detail".into(), Value::Null);
    out.insert("source".into(), "headers".into());
    out
}

/// Node's `observeUsage`: fold a reading into the cache under the usage lock.
/// A busy lock or a newer cached reading skips it (the next response brings
/// another); nothing here can fail the request it came from.
#[must_use]
pub fn observe(home: &Home, key: &str, observed: &Observed) -> Option<Map<String, Value>> {
    if observed.five_hour.is_none() && observed.weekly.is_none() {
        return None;
    }
    let _lock = Lock::acquire(&home.usage_lock(), Policy::USAGE).ok()?;
    let path = home.usage();
    let mut cache = UsageCache::read(&path);
    let empty = Map::new();
    let previous = cache
        .accounts
        .get(key)
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    // `Number(previous.fetchedAt) > fetchedAt`: a reading taken after this one wins.
    if previous
        .get("fetchedAt")
        .and_then(js::number)
        .is_some_and(|at| at > observed.fetched_at_ms)
    {
        return None;
    }
    let merged = merge_observed(previous, observed);
    cache
        .accounts
        .insert(key.to_owned(), Value::Object(merged.clone()));
    cache.write(&path).ok()?;
    Some(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inputs and the outputs of version 0.6.7's observeUsage, but for the
    /// reset time: epoch ms since 22 Dec 2026, where Node wrote an ISO string.
    const SEED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/usage/seed.json"
    ));
    const OBSERVED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/usage/observed.out.json"
    ));
    const SKIPPED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/usage/skipped.out.json"
    ));
    const FROM_V1: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/usage/from-v1.out.json"
    ));

    /// The reading as version 0.6.7's readQuotaHeaders gave it.
    fn reading(at: f64) -> Observed {
        Observed {
            five_hour: Some(ObservedWindow {
                pct: 42.0,
                resets_at_ms: Some(1_797_775_200_000.0),
                status: None,
            }),
            weekly: Some(ObservedWindow {
                pct: 15.0,
                resets_at_ms: None,
                status: None,
            }),
            overage: false,
            fetched_at_ms: at,
        }
    }

    #[test]
    fn writes_iso_times_as_javascript_does() {
        assert_eq!(crate::model::time::iso_js(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            crate::model::time::iso_js(1_797_775_200_000.0),
            "2026-12-20T14:00:00.000Z"
        );
        assert_eq!(
            crate::model::time::iso_js(951_868_799_500.9),
            "2000-02-29T23:59:59.500Z"
        );
        for ms in [
            0.0,
            951_868_799_500.0,
            1_797_775_200_123.0,
            4_102_444_800_000.0,
        ] {
            assert_eq!(
                crate::model::time::iso_ms(&crate::model::time::iso_js(ms)),
                Some(ms),
                "round trip {ms}"
            );
        }
    }

    fn home_with(text: Option<&str>) -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        if let Some(text) = text {
            std::fs::write(home.usage(), text).unwrap();
        }
        (dir, home)
    }

    /// An account whose week is used up is not read again before the week ends, so its five-hour
    /// window ends long before the next reading.
    #[test]
    fn a_window_that_has_reset_since_it_was_read_is_empty_and_the_others_stay() {
        let mut cache = UsageCache::default();
        let running = json!({"pct": 100, "resetsAt": 9_000, "status": "rejected"});
        cache.accounts.insert(
            "zai:work".into(),
            json!({
                "state": "ok", "fetchedAt": 1_000, "weekly": running,
                "fiveHour": {"pct": 51, "resetsAt": 5_000, "status": "rejected"},
                "scoped": [
                    {"name": "Opus", "pct": 80, "resetsAt": 5_000, "severity": "critical"},
                    {"name": "Fable", "pct": 30, "resetsAt": null},
                ],
            }),
        );
        let before = cache.clone().held_at(4_999.0);
        assert_eq!(before.accounts, cache.accounts, "nothing has reset yet");
        let after = cache.held_at(5_000.0);
        assert_eq!(
            after.accounts["zai:work"],
            json!({
                "state": "ok", "fetchedAt": 1_000, "weekly": running,
                "fiveHour": {"pct": 0, "resetsAt": null},
                "scoped": [
                    {"name": "Opus", "pct": 0, "resetsAt": null},
                    {"name": "Fable", "pct": 30, "resetsAt": null},
                ],
            })
        );
    }

    #[test]
    fn folds_a_reading_in_as_node_does() {
        let (_dir, home) = home_with(Some(SEED));
        assert!(observe(&home, "zai:chinese", &reading(1_797_760_000_000.0)).is_some());
        assert_eq!(std::fs::read_to_string(home.usage()).unwrap(), OBSERVED);
    }

    #[test]
    fn skips_a_reading_older_than_the_cached_one() {
        let (_dir, home) = home_with(Some(SEED));
        assert!(observe(&home, "zai:chinese", &reading(1.0)).is_none());
        assert_eq!(std::fs::read_to_string(home.usage()).unwrap(), SKIPPED);
    }

    #[test]
    fn starts_over_from_a_cache_of_another_version() {
        let (_dir, home) = home_with(Some("{\"version\": 1, \"accounts\": {\"x\": {}}}\n"));
        assert!(observe(&home, "zai:chinese", &reading(1_797_760_000_000.0)).is_some());
        assert_eq!(std::fs::read_to_string(home.usage()).unwrap(), FROM_V1);
        let cache = UsageCache::read(&home.usage());
        assert_eq!(cache.window("zai:chinese", "fiveHour").unwrap().pct, 42.0);
        assert_eq!(cache.state("zai:chinese"), Some("ok"));
    }

    #[test]
    fn a_windows_status_and_an_overage_reply_are_filed_and_the_next_plain_reply_clears_them() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let mut seen = reading(1_000.0);
        seen.five_hour.as_mut().unwrap().status = Some(crate::providers::WindowStatus::Rejected);
        seen.overage = true;
        let filed = observe(&home, "a/o", &seen).unwrap();
        assert_eq!(filed["fiveHour"]["status"], "rejected");
        assert_eq!(filed["overage"], true);
        assert!(
            filed["weekly"].get("status").is_none(),
            "no status said, none filed"
        );
        let plain = observe(&home, "a/o", &reading(2_000.0)).unwrap();
        assert!(plain["fiveHour"].get("status").is_none() && plain.get("overage").is_none());
    }
}
