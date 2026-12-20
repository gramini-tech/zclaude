//! The one clock: epoch milliseconds, and ISO-8601 with milliseconds and a `Z`
//! (JavaScript's `Date.now()` and `toISOString()`). Code that follows JavaScript's
//! number semantics (usage windows, the router's pacing) reads the same instant as
//! an `f64` through [`now_js`] and [`iso_js`].

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the epoch.
#[must_use]
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The same instant as a JavaScript number.
#[must_use]
pub fn now_js() -> f64 {
    js(now_ms())
}

/// Epoch milliseconds as a JavaScript number: exact for every date before the year 287,396.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn js(ms: i64) -> f64 {
    ms as f64
}

/// `new Date(ms).toISOString()` for a JavaScript number, the fraction of a millisecond dropped.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn iso_js(ms: f64) -> String {
    iso(ms.trunc() as i64)
}

/// `new Date(ms).toISOString()` for years 0000 to 9999.
#[must_use]
pub fn iso(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let in_day = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000
    )
}

/// The proleptic Gregorian date of a day count from 1970-01-01 (Hinnant's algorithm).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_as_to_iso_string() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_766_221_200_000), "2025-12-20T09:00:00.000Z");
        assert_eq!(iso(951_782_400_123), "2000-02-29T00:00:00.123Z");
    }
}
