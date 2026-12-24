//! US Pacific time (`America/Los_Angeles`), the clock Google's quotas reset on: a free-tier
//! daily limit and a paid day's budget both roll over at midnight there. The crate carries no
//! time-zone database, and the United States rule has been one since 2007: daylight time runs
//! from 02:00 on the second Sunday of March to 02:00 on the first Sunday of November.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Weekday};

const HOUR_MS: i64 = 3_600_000;
const PST_MS: i64 = -8 * HOUR_MS;
const PDT_MS: i64 = -7 * HOUR_MS;

/// The `n`th (1-based) given weekday of a month.
fn nth_weekday(year: i32, month: u32, weekday: Weekday, n: u32) -> Option<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let skip = (7 + weekday.num_days_from_monday() - first.weekday().num_days_from_monday()) % 7;
    first.checked_add_signed(Duration::days(i64::from(skip + 7 * (n - 1))))
}

fn utc_ms(date: NaiveDate, hour: u32) -> Option<i64> {
    Some(date.and_hms_opt(hour, 0, 0)?.and_utc().timestamp_millis())
}

fn date_of(ms: i64) -> Option<NaiveDate> {
    Some(DateTime::from_timestamp_millis(ms)?.naive_utc().date())
}

/// Whether daylight time is in force at this instant.
fn daylight(at_ms: i64) -> bool {
    let Some(year) = date_of(at_ms).map(|d| d.year()) else {
        return false;
    };
    // 02:00 standard (PST) is 10:00 UTC; 02:00 daylight (PDT) is 09:00 UTC.
    let start = nth_weekday(year, 3, Weekday::Sun, 2).and_then(|d| utc_ms(d, 10));
    let end = nth_weekday(year, 11, Weekday::Sun, 1).and_then(|d| utc_ms(d, 9));
    matches!((start, end), (Some(s), Some(e)) if at_ms >= s && at_ms < e)
}

/// Pacific's offset from UTC at this instant, in milliseconds.
#[must_use]
pub fn offset_ms(at_ms: i64) -> i64 {
    if daylight(at_ms) { PDT_MS } else { PST_MS }
}

/// The instant a Pacific calendar day begins. Midnight is never inside a changeover (they
/// happen at 02:00), so it is daylight time exactly when 07:00 UTC of that date is.
fn day_begins(date: NaiveDate) -> Option<i64> {
    let daylight_midnight = utc_ms(date, 7)?;
    Some(if daylight(daylight_midnight) {
        daylight_midnight
    } else {
        utc_ms(date, 8)?
    })
}

/// The Pacific calendar date of an instant.
fn pacific_date(at_ms: i64) -> Option<NaiveDate> {
    date_of(at_ms.checked_add(offset_ms(at_ms))?)
}

/// When the Pacific day holding this instant began.
#[must_use]
pub fn day_start_ms(at_ms: i64) -> Option<i64> {
    day_begins(pacific_date(at_ms)?)
}

/// When the next Pacific midnight comes, strictly after this instant.
#[must_use]
pub fn next_midnight_ms(at_ms: i64) -> Option<i64> {
    day_begins(pacific_date(at_ms)?.succ_opt()?)
}

/// When the Pacific month holding this instant began.
#[must_use]
pub fn month_start_ms(at_ms: i64) -> Option<i64> {
    day_begins(pacific_date(at_ms)?.with_day(1)?)
}

/// When the next Pacific month begins, strictly after this instant.
#[must_use]
pub fn next_month_start_ms(at_ms: i64) -> Option<i64> {
    let first = pacific_date(at_ms)?.with_day(1)?;
    let next = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)?
    };
    day_begins(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(date: &str, hour: u32) -> i64 {
        let day: NaiveDate = date.parse().unwrap();
        utc_ms(day, hour).unwrap()
    }

    #[test]
    fn midnight_pacific_follows_the_daylight_rule() {
        // 21 Dec 2026, 15:00 UTC is 07:00 PST: the next midnight is 22 Dec 08:00 UTC.
        let winter = at("2026-12-21", 15);
        assert_eq!(next_midnight_ms(winter), Some(at("2026-12-22", 8)));
        assert_eq!(day_start_ms(winter), Some(at("2026-12-21", 8)));
        // 15 Jul 2026, 15:00 UTC is 08:00 PDT: the next midnight is 16 Jul 07:00 UTC.
        let summer = at("2026-07-15", 15);
        assert_eq!(next_midnight_ms(summer), Some(at("2026-07-16", 7)));
        // 05:00 UTC on 16 Jul is still 15 Jul 22:00 PDT.
        assert_eq!(
            next_midnight_ms(at("2026-07-16", 5)),
            Some(at("2026-07-16", 7))
        );
    }

    #[test]
    fn the_changeovers_fall_on_the_second_sunday_of_march_and_the_first_of_november() {
        // 2026: Sundays 8 Mar and 1 Nov.
        assert_eq!(offset_ms(at("2026-03-08", 9)), PST_MS, "01:00 PST");
        assert_eq!(offset_ms(at("2026-03-08", 10)), PDT_MS, "03:00 PDT");
        assert_eq!(offset_ms(at("2026-11-01", 8)), PDT_MS, "01:00 PDT");
        assert_eq!(offset_ms(at("2026-11-01", 9)), PST_MS, "01:00 PST again");
        // The day of the spring change still begins in standard time; the day of the autumn
        // change begins in daylight time.
        assert_eq!(
            day_start_ms(at("2026-03-08", 20)),
            Some(at("2026-03-08", 8))
        );
        assert_eq!(
            day_start_ms(at("2026-11-01", 20)),
            Some(at("2026-11-01", 7))
        );
        // A 25-hour autumn day.
        assert_eq!(
            next_midnight_ms(at("2026-11-01", 20)).map(|n| n - at("2026-11-01", 7)),
            Some(25 * HOUR_MS)
        );
    }

    #[test]
    fn a_month_begins_at_its_first_pacific_midnight() {
        let mid = at("2026-12-21", 15);
        assert_eq!(month_start_ms(mid), Some(at("2026-12-01", 8)));
        assert_eq!(next_month_start_ms(mid), Some(at("2027-01-01", 8)));
        assert_eq!(
            next_month_start_ms(at("2026-03-15", 12)),
            Some(at("2026-04-01", 7))
        );
        // 03:00 UTC on 1 Jan is still 31 Dec in Pacific.
        assert_eq!(
            month_start_ms(at("2027-01-01", 3)),
            Some(at("2026-12-01", 8))
        );
    }
}
