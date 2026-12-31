//! The readings of an account's quota that other machines took. An account has one quota wherever it
//! is used, so whoever read it last knows best, and nobody has to ask for it again.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::js;
use super::lock::{Lock, Policy};
use super::paths::Home;
use super::usage::UsageCache;

/// What is known of an account's quota, as the cache has it.
pub type Reading = Map<String, Value>;

const FETCHED_AT: &str = "fetchedAt";
const BACKOFF_UNTIL: &str = "backoffUntil";
/// What the header of a reply does not tell, so that a reading from there may lack it.
const NOT_IN_HEADERS: [&str; 2] = ["scoped", "credits"];
/// How much later the same numbers are worth saying again, in milliseconds.
const SAME_AGAIN: f64 = 60_000.0;

fn time(of: &Reading, field: &str) -> f64 {
    let time = of.get(field).and_then(js::number);
    time.filter(|at| at.is_finite()).unwrap_or(0.0)
}

fn is_blank(value: &Value) -> bool {
    value.is_null() || value.as_array().is_some_and(Vec::is_empty)
}

/// When a reading was taken, and until when the provider may not be asked again.
fn times(of: &Reading) -> [f64; 2] {
    [FETCHED_AT, BACKOFF_UNTIL].map(|field| time(of, field))
}

/// `mine` with what `theirs` knows better: the numbers that were read later, and the longer wait
/// before the provider may be asked again. `None`: nothing.
#[must_use]
pub fn better(mine: Option<&Reading>, theirs: &Reading, now_ms: f64) -> Option<Reading> {
    let blank = Reading::new();
    let mine = mine.unwrap_or(&blank);
    merged((mine, times(mine)), (theirs, times(theirs)), now_ms)
}

type Timed<'a> = (&'a Reading, [f64; 2]);

fn merged(
    (mine, [at, waits]): Timed<'_>,
    (theirs, [at_there, waits_there]): Timed<'_>,
    now_ms: f64,
) -> Option<Reading> {
    // By a clock that is ahead a reading would stay the latest for as long as that.
    let at_there = at_there.min(now_ms);
    let is_later = at_there > at;
    if !is_later && waits_there <= waits.max(now_ms) {
        return None;
    }
    let mut out = if is_later { theirs } else { mine }.clone();
    for field in NOT_IN_HEADERS {
        let known = mine.get(field).filter(|known| !is_blank(known));
        if let Some(known) = known.filter(|_| out.get(field).is_none_or(is_blank)) {
            out.insert(field.into(), known.clone());
        }
    }
    let waits = waits.max(waits_there);
    let times = [
        (FETCHED_AT, is_later.then_some(at_there)),
        (BACKOFF_UNTIL, (waits > now_ms).then_some(waits)),
    ];
    let times = times.map(|(field, time)| Some((field.to_owned(), js::number_value(time?))));
    out.extend(times.into_iter().flatten());
    Some(out)
}

fn numbers(of: &Reading) -> Vec<(&String, &Value)> {
    let says_when = |field: &str| [FETCHED_AT, "source", "detail"].contains(&field);
    of.iter().filter(|(field, _)| !says_when(field)).collect()
}

/// Whether the others should hear of `mine`, where `known` is the best that anybody has said.
#[must_use]
pub fn is_worth_saying(known: Option<&Reading>, mine: &Reading, now_ms: f64) -> bool {
    known.is_none_or(|known| {
        let since = time(mine, FETCHED_AT) - time(known, FETCHED_AT);
        better(Some(known), mine, now_ms).is_some()
            && (since >= SAME_AGAIN || numbers(known) != numbers(mine))
    })
}

/// What of `told` is better than what `cache` has.
fn news(cache: &UsageCache, told: &BTreeMap<String, Reading>, now_ms: f64) -> Map<String, Value> {
    let one = |(key, theirs): (&String, &Reading)| {
        let mine = cache.accounts.get(key).and_then(Value::as_object);
        Some((key.clone(), better(mine, theirs, now_ms)?.into()))
    };
    told.iter().filter_map(one).collect()
}

/// Take what of `told` is better than what this machine has. All that it has then, and whether
/// anything was. `None`: the cache is in use, or cannot be written. Another time.
#[must_use]
pub fn take(
    home: &Home,
    told: &BTreeMap<String, Reading>,
    now_ms: f64,
) -> Option<(UsageCache, bool)> {
    let cache = UsageCache::read(&home.usage());
    let is_all_known = news(&cache, told, now_ms).is_empty();
    let as_it_is = is_all_known.then_some((cache, false));
    as_it_is.or_else(|| Some((taken(home, told, now_ms)?, true)))
}

fn taken(home: &Home, told: &BTreeMap<String, Reading>, now_ms: f64) -> Option<UsageCache> {
    let _lock = Lock::acquire(&home.usage_lock(), Policy::USAGE).ok()?;
    let mut cache = UsageCache::read(&home.usage());
    let news = news(&cache, told, now_ms);
    cache.accounts.extend(news);
    cache.write(&home.usage()).ok()?;
    Some(cache)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: f64 = 1_000_000.0;

    fn reading(value: &Value) -> Reading {
        value.as_object().unwrap().clone()
    }

    fn at(fetched_at: u32, pct: u32) -> Reading {
        reading(&json!({ "fetchedAt": fetched_at, "weekly": { "pct": pct } }))
    }

    #[test]
    fn the_later_reading_is_the_better_one() {
        assert_eq!(better(None, &at(5, 40), NOW), Some(at(5, 40)));
        assert_eq!(better(Some(&at(5, 40)), &at(6, 41), NOW), Some(at(6, 41)));
        assert_eq!(better(Some(&at(5, 40)), &at(5, 41), NOW), None);
        assert_eq!(better(Some(&at(6, 41)), &at(5, 40), NOW), None);
        let ahead = better(None, &at(9_000_000, 3), NOW).unwrap();
        assert_eq!(ahead["fetchedAt"], json!(1_000_000));
    }

    #[test]
    fn what_headers_do_not_tell_stays() {
        let mut mine = at(5, 40);
        mine.insert("scoped".into(), json!([{ "name": "a" }]));
        let mut theirs = at(6, 41);
        theirs.insert("scoped".into(), json!([]));
        let is = better(Some(&mine), &theirs, NOW).unwrap();
        assert_eq!(is["scoped"], mine["scoped"]);
        theirs.insert("scoped".into(), json!([{ "name": "b" }]));
        assert_eq!(better(Some(&mine), &theirs, NOW).unwrap(), theirs);
    }

    #[test]
    fn a_wait_holds_for_everybody_until_it_is_over() {
        let waits = |mut of: Reading, until: u32| {
            of.insert("backoffUntil".into(), until.into());
            of
        };
        let mine = at(6, 41);
        let is = better(Some(&mine), &waits(at(5, 40), 2_000_000), NOW);
        assert_eq!(is, Some(waits(mine.clone(), 2_000_000)));
        assert_eq!(
            better(Some(&mine), &waits(at(5, 40), 999_999), NOW),
            None,
            "over"
        );
        let later = better(Some(&waits(mine, 2_000_000)), &at(7, 42), NOW);
        assert_eq!(later, Some(waits(at(7, 42), 2_000_000)));
    }

    #[test]
    fn the_same_numbers_are_said_again_after_a_minute() {
        assert!(is_worth_saying(None, &at(5, 40), NOW));
        assert!(is_worth_saying(Some(&at(5, 40)), &at(6, 41), NOW));
        assert!(!is_worth_saying(Some(&at(5, 40)), &at(6, 40), NOW));
        assert!(is_worth_saying(Some(&at(5, 40)), &at(60_005, 40), NOW));
        assert!(!is_worth_saying(Some(&at(6, 41)), &at(5, 40), NOW));
    }
}
