//! The one clock, always in UTC: epoch milliseconds, and ISO-8601 with milliseconds and a `Z`
//! (JavaScript's `Date.now()` and `toISOString()`). Code that follows JavaScript's
//! number semantics (usage windows, the router's pacing) reads the same instant as
//! an `f64` through [`now_js`] and [`iso_js`].

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// How far the right time is ahead of this machine's clock, by the time servers (`crate::clock`).
static AHEAD_MS: AtomicI64 = AtomicI64::new(0);

/// From now on the right time is so far ahead of this machine's clock.
pub fn correct(ahead_ms: i64) {
    AHEAD_MS.store(ahead_ms, Ordering::Relaxed);
}

/// The right time: milliseconds since the epoch. What is recorded, sent or compared with another
/// machine's time is this.
#[must_use]
pub fn now_ms() -> i64 {
    system_ms().saturating_add(AHEAD_MS.load(Ordering::Relaxed))
}

/// The same moment on the wall of whoever sits at this machine: only to be shown.
#[must_use]
pub fn now_local() -> chrono::DateTime<chrono::Local> {
    let at = chrono::DateTime::from_timestamp_millis(now_ms()).unwrap_or_default();
    at.with_timezone(&chrono::Local)
}

/// This machine's own clock, right or wrong: only for how old a file is, as its time comes from
/// the same clock.
#[must_use]
#[allow(clippy::disallowed_methods)] // the one place
pub fn system() -> SystemTime {
    SystemTime::now()
}

/// The machine's clock in milliseconds since the epoch.
#[must_use]
pub fn system_ms() -> i64 {
    system_us() / 1000
}

/// The machine's clock in microseconds since the epoch.
#[must_use]
pub fn system_us() -> i64 {
    since_epoch(system(), |d| d.as_micros())
}

/// When a file was written, by the right time.
#[must_use]
pub fn of_file(at: SystemTime) -> i64 {
    since_epoch(at, |d| d.as_millis()).saturating_add(AHEAD_MS.load(Ordering::Relaxed))
}

/// What a file has as its time that was written at `ms`, by the right time.
#[must_use]
pub fn in_files(ms: i64) -> SystemTime {
    let ms = ms.saturating_sub(AHEAD_MS.load(Ordering::Relaxed));
    UNIX_EPOCH + std::time::Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

fn since_epoch(at: SystemTime, unit: impl Fn(std::time::Duration) -> u128) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(unit(d)).unwrap_or(i64::MAX))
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

/// A JavaScript millisecond time as whole non-negative milliseconds (clamped to [0, 2^53]).
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped first
pub fn whole_ms(at: f64) -> u64 {
    if at.is_nan() {
        return 0;
    }
    at.clamp(0.0, 9_007_199_254_740_992.0) as u64
}

/// A moment as a person reads it on this machine's clock: `14:20` within a day of
/// `now_ms`, `Tue 14:20` further out (empty for a time chrono cannot place).
#[must_use]
pub fn local_clock(at_ms: u64, now_ms: u64) -> String {
    let Some(at) = i64::try_from(at_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
    else {
        return String::new();
    };
    let format = if at_ms.saturating_sub(now_ms) < 86_400_000 {
        "%H:%M"
    } else {
        "%a %H:%M"
    };
    at.with_timezone(&chrono::Local).format(format).to_string()
}

/// A stretch of time as it is said.
#[must_use]
pub fn span(ms: u64) -> String {
    match ms / 1000 {
        s if s < 120 => format!("{s} s"),
        s if s < 2 * 3600 => format!("{} min", s / 60),
        s if s < 2 * 86_400 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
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

/// Epoch ms from an ISO-8601 UTC time as `toISOString` writes it (`YYYY-MM-DDTHH:MM:SS.sssZ`, the
/// fraction optional). The text is often a provider's: anything but a time of the years 0 to 9999 is `None`.
#[must_use]
pub fn iso_ms(iso: &str) -> Option<f64> {
    let (date, time) = iso.strip_suffix('Z')?.split_once('T')?;
    Some(js(day_of(date)? * 86_400_000 + in_day(time)?))
}

/// The day count of `YYYY-MM-DD`.
fn day_of(date: &str) -> Option<i64> {
    let [year, month, day] = numbers(date, '-')?;
    let real = (1..=12).contains(&month) && (1..=31).contains(&day);
    real.then(|| days(year, month, day))
}

/// The milliseconds of `HH:MM:SS.sss` (a leap second counts as the next minute's first).
fn in_day(time: &str) -> Option<i64> {
    let (time, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let [hour, minute, second] = numbers(time, ':')?;
    let ms = format!("{fraction:0<3}").get(..3).and_then(number)?;
    let real = hour <= 23 && minute <= 59 && second <= 60;
    real.then_some(((hour * 60 + minute) * 60 + second) * 1000 + ms)
}

/// The three numbers of a date or of a time of day.
fn numbers(text: &str, between: char) -> Option<[i64; 3]> {
    let parts: Option<Vec<i64>> = text.splitn(3, between).map(number).collect();
    parts?.try_into().ok()
}

/// A number of one to four digits, without a sign.
fn number(text: &str) -> Option<i64> {
    let digits = text.len() <= 4 && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| digits)
}

/// The day count from 1970-01-01 of a proleptic Gregorian date: what [`civil`] undoes.
const fn days(year: i64, month: i64, day: i64) -> i64 {
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let doy = (153 * month + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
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

    #[test]
    fn every_day_of_the_years_0_to_9999_is_read_back_as_it_was_written() {
        let (first, last) = (days(0, 1, 1), days(9999, 12, 31));
        assert_eq!((first, last), (-719_528, 2_932_896));
        for count in first..=last {
            let (year, month, day) = civil(count);
            assert_eq!(days(year, month, day), count, "{year}-{month}-{day}");
        }
    }

    /// A reset time is a provider's text: a year without end or an hour before midnight is no time.
    #[test]
    fn a_time_that_no_clock_shows_is_none() {
        for text in [
            "9223372036854775807-01-01T00:00:00Z",
            "2026-12-20T-5:00:00Z",
            "2026-12-+2T05:00:00Z",
            "2026-12-20T05:00:00.-50Z",
            "2026-12-20T05:00:00.é9Z",
        ] {
            assert_eq!(iso_ms(text), None, "{text}");
        }
    }
}

/// What holds for every value (`sh scripts/proofs.sh`).
#[cfg(kani)]
mod proofs {
    use super::{civil, whole_ms};

    /// Any instant that a number can hold has a date that a calendar has, without an overflow.
    #[kani::proof]
    fn every_instant_has_a_month_and_a_day() {
        let ms: i64 = kani::any();
        let (_, month, day) = civil(ms.div_euclid(86_400_000));
        assert!((1..=12).contains(&month) && (1..=31).contains(&day));
    }

    #[kani::proof]
    fn whole_milliseconds_stay_exact_numbers() {
        let at: f64 = kani::any();
        let whole = whole_ms(at);
        assert!(whole <= 1 << 53);
        assert!(!(1.0..9_007_199_254_740_992.0).contains(&at) || whole > 0);
    }
}
