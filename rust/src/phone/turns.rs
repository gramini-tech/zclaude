//! What each device is told now of what is due, and what waits: while the person is at a screen, and
//! through the hours in which that device is to be quiet. What waited and is still so comes after.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::notices::{Notice, Read};

const MINUTE_MS: i64 = 60_000;
/// Minutes of a day.
const DAY: i64 = 24 * 60;
/// No place on earth is further from UTC, in minutes.
const FURTHEST: i64 = 14 * 60;

/// Hours in which a device is told nothing, each in minutes from midnight where the device is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quiet {
    from: i64,
    to: i64,
    /// How many minutes its clock is before UTC.
    offset: i64,
}

impl Quiet {
    #[must_use]
    pub fn is_right(&self) -> bool {
        let is_of_a_day = |minute: i64| (0..DAY).contains(&minute);
        is_of_a_day(self.from) && is_of_a_day(self.to) && self.offset.abs() <= FURTHEST
    }

    /// The end of the quiet hours in which `at` lies. `None`: it lies in none.
    fn end(&self, at: i64) -> Option<i64> {
        let minute = at.div_euclid(MINUTE_MS);
        let passed = (minute + self.offset - self.from).rem_euclid(DAY);
        let long = (self.to - self.from).rem_euclid(DAY);
        (passed < long).then(|| (minute + long - passed) * MINUTE_MS)
    }
}

/// What a device wants to be told.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wish {
    /// Also of teams that finished and stand still.
    pub finished: bool,
    pub quiet: Option<Quiet>,
}

/// What comes of one look at the deck for one device.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Turn {
    /// All that it was told and is still so.
    pub told: BTreeSet<String>,
    pub new: Vec<Notice>,
    /// How long until something that waits may be told.
    pub next_ms: Option<i64>,
}

impl Wish {
    fn wants(&self, notice: &Notice, now: i64) -> bool {
        let quiet = |at| self.quiet.and_then(|quiet| quiet.end(at));
        let is_heard = notice.waits || self.finished;
        is_heard && notice.is_news(|came| quiet(came).unwrap_or(came), now)
    }

    /// `told`: what the device was told; `None` when it was only just turned on, and whoever did that
    /// has seen what is so. `screen_ms`: so long the person is still taken to be at a screen.
    #[must_use]
    pub fn turn(
        &self,
        told: Option<&BTreeSet<String>>,
        read: &Read,
        (now, screen_ms): (i64, Option<i64>),
    ) -> Turn {
        let due = read.due.iter().filter(|notice| self.wants(notice, now));
        let is_new = |notice: &&Notice| told.is_some_and(|told| !told.contains(&notice.key));
        let (new, old): (Vec<&Notice>, Vec<&Notice>) = due.partition(is_new);
        let still = told
            .into_iter()
            .flatten()
            .filter(|key| read.so.contains(*key));
        let still = still.chain(old.into_iter().map(|notice| &notice.key));
        let quiet_ms = self.quiet.and_then(|quiet| quiet.end(now));
        Turn {
            told: still.cloned().collect(),
            new: new.into_iter().cloned().collect(),
            next_ms: None,
        }
        .after(quiet_ms.map(|end| end - now).max(screen_ms))
    }
}

impl Turn {
    /// The same where nothing may be told for `wait_ms` yet.
    fn after(mut self, wait_ms: Option<i64>) -> Self {
        if wait_ms.is_some() {
            self.next_ms = wait_ms.filter(|_| !self.new.is_empty());
            self.new.clear();
        }
        let new = self.new.iter().map(|notice| notice.key.clone());
        self.told.extend(new);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 60 * MINUTE_MS;
    /// 00:00 UTC of some day.
    const MIDNIGHT: i64 = 20_000 * DAY * MINUTE_MS;

    fn notice(key: &str, waits: bool, came_ms: Option<i64>) -> Notice {
        Notice {
            key: key.to_owned(),
            title: String::new(),
            body: String::new(),
            to: String::new(),
            room: String::new(),
            waits,
            came_ms,
        }
    }

    fn read(due: Vec<Notice>) -> Read {
        let so = due.iter().map(|notice| notice.key.clone()).collect();
        Read {
            due,
            so,
            next_ms: None,
        }
    }

    fn keys(turn: &Turn) -> Vec<&str> {
        turn.new.iter().map(|notice| notice.key.as_str()).collect()
    }

    /// From 22:00 to 07:00, two hours before UTC.
    fn night() -> Wish {
        let quiet = Quiet {
            from: 22 * 60,
            to: 7 * 60,
            offset: 120,
        };
        Wish {
            finished: false,
            quiet: Some(quiet),
        }
    }

    #[test]
    fn quiet_hours_go_over_midnight_and_by_the_clock_of_the_device() {
        let quiet = night().quiet.unwrap();
        let end = |hour: i64| quiet.end(MIDNIGHT + hour * HOUR);
        let morning = MIDNIGHT + 5 * HOUR;
        assert_eq!((end(-5), end(-4)), (None, Some(morning)));
        assert_eq!((end(4), end(5)), (Some(morning), None));
        let never = Quiet {
            to: 22 * 60,
            ..quiet
        };
        assert_eq!(never.end(MIDNIGHT), None, "from and to are the same");
        assert!(quiet.is_right());
        assert!(!Quiet { from: DAY, ..quiet }.is_right());
        assert!(
            !Quiet {
                offset: 900,
                ..quiet
            }
            .is_right()
        );
    }

    #[test]
    fn what_came_in_the_quiet_hours_and_is_still_so_is_told_after_them() {
        let failed = notice("failed/1/s1", true, Some(MIDNIGHT));
        let old = notice("failed/2/s2", true, Some(MIDNIGHT - 6 * HOUR));
        let read = read(vec![failed, notice("ask/a/s3", true, None), old]);
        let none = BTreeSet::new();
        let turn = |at| night().turn(Some(&none), &read, (at, None));
        let night = turn(MIDNIGHT + 2 * HOUR);
        assert_eq!((keys(&night), night.next_ms), (vec![], Some(3 * HOUR)));
        assert_eq!(night.told, none, "nobody was told of it");
        let morning = turn(MIDNIGHT + 5 * HOUR);
        assert_eq!(
            keys(&morning),
            ["failed/1/s1", "ask/a/s3"],
            "the other was old before"
        );
        assert_eq!(keys(&turn(MIDNIGHT + 7 * HOUR)), ["ask/a/s3"]);
    }

    #[test]
    fn nobody_rings_while_the_person_is_at_a_screen_and_what_is_still_so_rings_after() {
        let read = read(vec![notice("ask/a/s1", true, None)]);
        let none = BTreeSet::new();
        let wish = Wish::default();
        let there = wish.turn(Some(&none), &read, (0, Some(40_000)));
        assert_eq!((keys(&there), there.next_ms), (vec![], Some(40_000)));
        let away = wish.turn(Some(&there.told), &read, (40_000, None));
        assert_eq!(keys(&away), ["ask/a/s1"]);
        let again = wish.turn(Some(&away.told), &read, (50_000, None));
        assert_eq!((keys(&again), again.next_ms), (vec![], None), "told once");
        let answered = wish.turn(Some(&away.told), &Read::default(), (60_000, None));
        assert_eq!(answered, Turn::default());
    }

    #[test]
    fn a_device_that_was_just_turned_on_is_not_told_what_its_owner_has_before_them() {
        let read = read(vec![
            notice("ask/a/s1", true, None),
            notice("done/3/s1", false, Some(0)),
        ]);
        let first = Wish::default().turn(None, &read, (0, None));
        assert_eq!((keys(&first), first.told.len()), (vec![], 1));
    }
}
