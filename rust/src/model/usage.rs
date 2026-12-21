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

/// One usage window as the router ranks by it. The cache holds `resetsAt` in
/// two forms (epoch ms from the usage endpoint, an ISO string from response
/// headers); both read as epoch ms here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// 0 to 100.
    pub pct: f64,
    pub resets_at_ms: Option<f64>,
}

/// One window as the quota headers give it: a percentage and, when the reset
/// header came, its time as `toISOString()` writes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ObservedWindow {
    pub pct: f64,
    pub resets_at: Option<String>,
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

    /// The window an entry holds (`fiveHour` or `weekly`), if any.
    #[must_use]
    pub fn window(&self, key: &str, which: &str) -> Option<Window> {
        let window = self.accounts.get(key)?.get(which)?;
        let resets = match window.get("resetsAt") {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(iso)) => iso_ms(iso),
            _ => None,
        };
        Some(Window {
            pct: window.get("pct").and_then(Value::as_f64)?,
            resets_at_ms: resets,
        })
    }

    /// An entry's state (`ok`, `stale`, `unauthorized`, ...).
    #[must_use]
    pub fn state(&self, key: &str) -> Option<&str> {
        self.accounts.get(key)?.get("state").and_then(Value::as_str)
    }
}

/// Node's `mergeWindow`: the fresher percentage, the reset time only the endpoint knows.
fn merge_window(fresh: Option<&ObservedWindow>, kept: Option<&Value>) -> Value {
    let Some(fresh) = fresh else {
        return kept.cloned().unwrap_or(Value::Null);
    };
    // `fresh.resetsAt ?? kept?.resetsAt ?? null`
    let resets = fresh
        .resets_at
        .clone()
        .map(Value::from)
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

/// Epoch ms from an ISO-8601 UTC time as `Date.prototype.toISOString` writes
/// it (`YYYY-MM-DDTHH:MM:SS.sssZ`, the fraction optional).
#[must_use]
#[allow(clippy::many_single_char_names)] // the names of the published algorithm
pub fn iso_ms(iso: &str) -> Option<f64> {
    let iso = iso.strip_suffix('Z')?;
    let (date, time) = iso.split_once('T')?;
    let mut d = date.splitn(3, '-').map(str::parse::<i64>);
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.splitn(3, ':').map(str::parse::<i64>);
    let (h, min, sec) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    let millis: i64 = format!("{frac:0<3}").get(..3)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || h > 23 || min > 59 || sec > 60 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    #[allow(clippy::cast_precision_loss)]
    Some((((days * 24 + h) * 60 + min) * 60 + sec) as f64 * 1000.0 + millis as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inputs and Node's outputs from observeUsage (rust/goldens/node-writers.mjs).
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

    /// The reading node-writers.mjs gives Node: readQuotaHeaders' shape.
    fn reading(at: f64) -> Observed {
        Observed {
            five_hour: Some(ObservedWindow {
                pct: 42.0,
                resets_at: Some("2026-12-20T14:00:00.000Z".into()),
                status: None,
            }),
            weekly: Some(ObservedWindow {
                pct: 15.0,
                resets_at: None,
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
                iso_ms(&crate::model::time::iso_js(ms)),
                Some(ms),
                "round trip {ms}"
            );
        }
    }

    #[test]
    fn reads_iso_times_as_javascript_does() {
        assert_eq!(iso_ms("1970-01-01T00:00:00.000Z"), Some(0.0));
        assert_eq!(
            iso_ms("2026-12-20T14:00:00.000Z"),
            Some(1_797_775_200_000.0)
        );
        assert_eq!(iso_ms("2000-02-29T23:59:59.5Z"), Some(951_868_799_500.0));
        assert_eq!(iso_ms("2026-13-01T00:00:00Z"), None);
        assert_eq!(iso_ms("nonsense"), None);
    }

    fn home_with(text: Option<&str>) -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        if let Some(text) = text {
            std::fs::write(home.usage(), text).unwrap();
        }
        (dir, home)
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
