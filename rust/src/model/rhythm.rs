//! How often something comes again: a stretch of time (`5m`), or the five fields of a crontab
//! line (`0 9 * * 1-5`), read by the clock on the wall of whoever sits at this machine.

use std::ops::RangeInclusive;

use chrono::{DateTime, Datelike as _, Days, Local, NaiveDate, TimeZone as _};

use super::time::span;

/// The shortest stretch: each time costs a reply.
const SHORTEST_MS: u64 = 10_000;
/// The furthest that is looked for a day: a line for the 29th of February has one within it.
const DAYS_MAX: u64 = 366 * 8;
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rhythm {
    Every(u64),
    At(Line),
}

/// A crontab line; the numbers of a field are the bits that are set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    /// Both the days and the weekdays are named: then either will do.
    is_either: bool,
}

/// What a field may hold: its numbers, and names for them from the first one on.
struct Field {
    name: &'static str,
    numbers: RangeInclusive<u32>,
    names: &'static [&'static str],
}

impl Rhythm {
    /// Reads `30s`, `5m`, `2h`, `1d` or a crontab line; else what is wrong with it.
    pub fn of(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let fields: Vec<&str> = text.split_whitespace().collect();
        match (stretch(text), fields.as_slice()) {
            (Some(ms), _) if ms < SHORTEST_MS => Err(format!(
                "{text} is too short: {} at least.",
                span(SHORTEST_MS)
            )),
            (Some(ms), _) => Ok(Self::Every(ms)),
            (None, [minutes, hours, days, months, weekdays]) => {
                Line::of([minutes, hours, days, months, weekdays]).map(Self::At)
            }
            _ => Err(format!(
                "{text:?} is no rhythm: write a time such as 5m or 2h, or the five fields of a crontab line."
            )),
        }
    }

    /// When it comes next after `now`; `None` for a day that no calendar has.
    #[must_use]
    pub fn next_ms(&self, now: u64) -> Option<u64> {
        match self {
            Self::Every(ms) => Some(now.saturating_add(*ms)),
            Self::At(line) => {
                let now = Local.timestamp_millis_opt(i64::try_from(now).ok()?);
                let next = line.next(&now.single()?)?;
                u64::try_from(next.timestamp_millis()).ok()
            }
        }
    }
}

/// A number and its unit.
fn stretch(text: &str) -> Option<u64> {
    let (number, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(seconds * 1000)
}

impl Line {
    fn of([minutes, hours, days, months, weekdays]: [&str; 5]) -> Result<Self, String> {
        let field = |name, numbers, names| Field {
            name,
            numbers,
            names,
        };
        let named = field("weekday", 0..=7, &WEEKDAYS).read(weekdays)?;
        Ok(Self {
            minutes: field("minute", 0..=59, &[]).read(minutes)?,
            hours: field("hour", 0..=23, &[]).read(hours)?,
            days: field("day", 1..=31, &[]).read(days)?,
            months: field("month", 1..=12, &MONTHS).read(months)?,
            // Sunday is 0 and 7.
            weekdays: named | named >> 7,
            is_either: !days.starts_with('*') && !weekdays.starts_with('*'),
        })
    }

    fn is_on(&self, day: NaiveDate) -> bool {
        let in_month = has(self.days, day.day());
        let in_week = has(self.weekdays, day.weekday().num_days_from_sunday());
        has(self.months, day.month())
            && if self.is_either {
                in_month || in_week
            } else {
                in_month && in_week
            }
    }

    fn next(&self, now: &DateTime<Local>) -> Option<DateTime<Local>> {
        let today = now.date_naive();
        let mut days = (0..DAYS_MAX).filter_map(|n| today.checked_add_days(Days::new(n)));
        days.find_map(|day| {
            let mut moments = self.moments(day);
            moments.find(|moment| moment > now)
        })
    }

    /// Its moments on a day. One that the clock leaps over in spring is none; one that it shows
    /// twice in autumn is the first of the two.
    fn moments(&self, day: NaiveDate) -> impl Iterator<Item = DateTime<Local>> + use<'_> {
        let hours = (0..24).filter(move |hour| self.is_on(day) && has(self.hours, *hour));
        let clock = hours.flat_map(|hour| (0..60).map(move |minute| (hour, minute)));
        let clock = clock.filter(|(_, minute)| has(self.minutes, *minute));
        clock.filter_map(move |(hour, minute)| {
            let on_the_wall = day.and_hms_opt(hour, minute, 0)?;
            Local.from_local_datetime(&on_the_wall).earliest()
        })
    }
}

const fn has(bits: u64, number: u32) -> bool {
    bits & (1 << number) != 0
}

impl Field {
    fn read(&self, text: &str) -> Result<u64, String> {
        let parts = text.split(',').map(|part| self.part(part));
        let bits: Option<u64> = parts.sum();
        bits.filter(|bits| *bits != 0).ok_or_else(|| {
            let (first, last) = (self.numbers.start(), self.numbers.end());
            format!(
                "{text:?} is no {} of a crontab line: {first} to {last}, *, a-b, */n or several with commas.",
                self.name
            )
        })
    }

    /// `*`, `4`, `1-5`, and each with `/n` for every nth.
    fn part(&self, text: &str) -> Option<u64> {
        let (range, step) = text.split_once('/').unwrap_or((text, "1"));
        let step: usize = step.parse().ok().filter(|step| *step > 0)?;
        let numbers = self.range(range, text != range)?;
        Some(numbers.step_by(step).fold(0, |bits, n| bits | 1 << n))
    }

    /// The numbers of a part without its step. `5/15` goes on to the end of the field.
    fn range(&self, text: &str, has_step: bool) -> Option<RangeInclusive<u32>> {
        if text == "*" {
            return Some(self.numbers.clone());
        }
        let (from, to) = text.split_once('-').unwrap_or((text, text));
        let last = if has_step && from == to {
            Some(*self.numbers.end())
        } else {
            self.number(to)
        };
        self.number(from).zip(last).map(|(from, to)| from..=to)
    }

    fn number(&self, text: &str) -> Option<u32> {
        let name = text.to_ascii_lowercase();
        let named = self.names.iter().position(|known| *known == name);
        let named = named.and_then(|at| u32::try_from(at).ok());
        let number = named.map(|at| at + self.numbers.start());
        let number = number.or_else(|| text.parse().ok())?;
        self.numbers.contains(&number).then_some(number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(line: &str, from: &str) -> String {
        let from = chrono::NaiveDateTime::parse_from_str(from, "%Y-%m-%d %H:%M").unwrap();
        let from = Local.from_local_datetime(&from).earliest().unwrap();
        let Rhythm::At(line) = Rhythm::of(line).unwrap() else {
            panic!("{line} is a crontab line");
        };
        let next = line.next(&from).unwrap();
        next.format("%Y-%m-%d %H:%M").to_string()
    }

    #[test]
    fn a_crontab_line_comes_when_cron_would_run_it() {
        // The 29th of December 2026 is a Tuesday.
        for (line, wanted) in [
            ("*/5 * * * *", "2026-12-29 10:05"),
            ("0 9 * * *", "2026-12-30 09:00"),
            ("30 14 * * 1-5", "2026-12-29 14:30"),
            ("0 9 * * mon", "2027-01-04 09:00"),
            ("0 9 * * 7", "2027-01-03 09:00"),
            ("15,45 8-10/2 * * *", "2026-12-29 10:15"),
            ("0 0 29 2 *", "2028-02-29 00:00"),
            // Either the 1st or a Wednesday.
            ("0 12 1 * 3", "2026-12-30 12:00"),
            ("0 12 1 jan *", "2027-01-01 12:00"),
        ] {
            assert_eq!(next(line, "2026-12-29 10:00"), wanted, "{line}");
        }
    }

    #[test]
    fn a_stretch_is_counted_from_now_and_what_is_neither_says_so() {
        for (text, ms) in [("30s", 30_000), ("5m", 300_000), ("2h", 7_200_000)] {
            assert_eq!(Rhythm::of(text), Ok(Rhythm::Every(ms)));
        }
        assert_eq!(Rhythm::of("5m").unwrap().next_ms(1000), Some(301_000));
        for wrong in [
            "",
            "5",
            "1s",
            "soon",
            "61 * * * *",
            "* * * *",
            "*/0 * * * *",
            "5-1 * * * *",
            "é",
        ] {
            assert!(Rhythm::of(wrong).is_err(), "{wrong:?}");
        }
        assert_eq!(Rhythm::of("0 0 31 2 *").unwrap().next_ms(0), None);
    }
}
