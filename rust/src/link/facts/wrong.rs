//! What is wrong with this machine, as far as it can tell by itself, for whoever looks after it.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};

use super::Room;
use crate::model::disk::GIGABYTE;
use crate::model::time::now_ms;
use crate::model::version;

const HOUR_MS: i64 = 3_600_000;
/// The disk is looked at over a day, with one reading an hour.
const DAY: usize = 24;
/// A disk that is full in so many days at the pace of the last one is as bad as a full one.
const SOON_DAYS: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    Info,
    Warn,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Wrong {
    pub grade: Grade,
    pub text: String,
    /// The look that shows more of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look: Option<&'static str>,
}

impl Wrong {
    /// What `hindered` this machine in being as the fleet's store has it.
    #[must_use]
    pub fn hindered(why: &str) -> Self {
        Self {
            grade: Grade::Warn,
            text: format!("It is not as the fleet's store has it: {why}"),
            look: Some("doctor"),
        }
    }

    /// Commands of `teams` sessions found no program of this name.
    #[must_use]
    pub fn missed((program, teams): (String, usize)) -> Self {
        let who = if teams == 1 {
            "An agent".to_owned()
        } else {
            format!("{teams} agents")
        };
        Self {
            grade: Grade::Info,
            text: format!("{who} missed the program `{program}` here this week."),
            look: None,
        }
    }
}

/// How nearly all of something is used up, where that is worth a word.
const fn grade(room: Room) -> Option<Grade> {
    match room.free.saturating_mul(100).checked_div(room.total) {
        Some(..5) => Some(Grade::Bad),
        Some(5..10) => Some(Grade::Warn),
        _ => None,
    }
}

pub fn of_memory(room: Room) -> Option<Wrong> {
    grade(room).map(|grade| Wrong {
        grade,
        text: format!("The memory is nearly full: {room} are free."),
        look: Some("memory"),
    })
}

/// How much was free at each hour of the last day, the oldest first.
#[derive(Debug, Default)]
pub struct Day(VecDeque<(i64, u64)>);

impl Day {
    /// Take a reading, and say how much was used since the one of a day before; `None` until there
    /// is one.
    fn used(&mut self, free: u64, now_ms: i64) -> Option<u64> {
        let last = self.0.back().map(|(at, _)| *at);
        if last.is_none_or(|at| now_ms - at >= HOUR_MS) {
            self.0.push_back((now_ms, free));
        }
        if self.0.len() <= DAY {
            return None;
        }
        self.0.drain(..self.0.len() - DAY - 1);
        let before = self.0.front().map(|(_, free)| *free);
        before.map(|before| before.saturating_sub(free))
    }
}

fn of_the_day(room: Room, used: Option<u64>) -> Option<Wrong> {
    let used = used.filter(|used| *used >= GIGABYTE);
    let is_soon = used.is_some_and(|used| room.free < used * SOON_DAYS);
    let grade = if is_soon {
        Some(Grade::Bad)
    } else {
        grade(room)
    }?;
    let day = used.map(|used| format!(", and the last day used {} GB", used / GIGABYTE));
    let full = 100 - room.free.saturating_mul(100).checked_div(room.total)?;
    let free = room.free_gb();
    Some(Wrong {
        grade,
        text: format!(
            "The disk is {full} % full: {free} GB are free{}.",
            day.unwrap_or_default()
        ),
        look: Some("disk"),
    })
}

pub fn of_disk(room: Room) -> Option<Wrong> {
    static DAY: Mutex<Day> = Mutex::new(Day(VecDeque::new()));
    let mut day = DAY.lock().unwrap_or_else(PoisonError::into_inner);
    of_the_day(room, day.used(room.free, now_ms()))
}

/// The version that the machine of `row` runs.
fn version_of(row: &Value) -> Option<String> {
    let version = row.pointer("/is/version")?.as_str()?;
    Some(version.to_owned())
}

/// Write down for each machine of `rows` that runs an older cdeck than another one. Whoever reads the
/// list says so: a machine that is behind does not know it.
pub fn say_who_is_behind(rows: &mut [Value]) {
    let all = rows.iter().filter_map(version_of);
    let Some(newest) = all.max_by(|a, b| version::compare(a, b)) else {
        return;
    };
    for row in rows {
        let Some(version) = version_of(row).filter(|own| version::compare(own, &newest).is_lt())
        else {
            continue;
        };
        let behind = json!(Wrong {
            grade: Grade::Warn,
            text: format!(
                "It runs cdeck {version}, and {newest} is in the fleet: `cdeck self update` there."
            ),
            look: None,
        });
        match row.pointer_mut("/is/wrong").and_then(Value::as_array_mut) {
            Some(wrong) => wrong.push(behind),
            None => {
                if let Some(is) = row.get_mut("is").and_then(Value::as_object_mut) {
                    is.insert("wrong".to_owned(), json!([behind]));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_behind_the_newest_of_the_fleet_is_told_also_where_it_tells_nothing_of_itself() {
        let row =
            |version: Value, wrong: Value| json!({ "is": { "version": version, "wrong": wrong } });
        let mut rows = [
            row(json!("0.9.0"), json!([])),
            row(json!("0.10.0"), json!([])),
            row(json!("0.8.1"), json!([{ "text": "before" }])),
            json!({ "is": { "version": "0.8.0" } }),
            json!({ "is": {} }),
        ];
        say_who_is_behind(&mut rows);
        let count = |row: &Value| row["is"]["wrong"].as_array().map(Vec::len);
        assert_eq!(
            rows.each_ref().map(count),
            [Some(1), Some(0), Some(2), Some(1), None]
        );
        let text = rows[0]["is"]["wrong"][0]["text"].as_str().unwrap();
        assert!(text.contains("0.9.0") && text.contains("0.10.0"), "{text}");
    }

    fn room(total: u64, free: u64) -> Room {
        Room {
            total: total * GIGABYTE,
            free: free * GIGABYTE,
        }
    }

    #[test]
    fn a_disk_is_wrong_when_little_is_left_or_when_a_few_days_like_the_last_fill_it() {
        let said = |free, used: Option<u64>| {
            let wrong = of_the_day(room(1000, free), used.map(|gb| gb * GIGABYTE));
            wrong.map(|wrong| (wrong.grade, wrong.text))
        };
        assert_eq!(said(100, None), None);
        let text = |text: &str| text.to_owned();
        assert_eq!(
            said(99, None),
            Some((Grade::Warn, text("The disk is 91 % full: 99 GB are free.")))
        );
        assert_eq!(said(49, None).unwrap().0, Grade::Bad);
        let day = "The disk is 80 % full: 200 GB are free, and the last day used 70 GB.";
        assert_eq!(said(200, Some(70)), Some((Grade::Bad, text(day))));
        assert_eq!(said(200, Some(60)), None);
        assert_eq!(of_the_day(Room { total: 0, free: 0 }, None), None);
        assert_eq!(of_memory(room(64, 32)), None);
        assert_eq!(
            of_memory(room(64, 3)).unwrap().text,
            "The memory is nearly full: 3 of 64 GB are free."
        );
    }

    #[test]
    fn what_a_day_used_is_known_after_a_day_and_moves_on_with_it() {
        let mut day = Day::default();
        for hour in 0..24 {
            assert_eq!(
                day.used(1000 - hour, i64::try_from(hour).unwrap() * HOUR_MS),
                None
            );
            assert_eq!(
                day.used(0, i64::try_from(hour).unwrap() * HOUR_MS + 1),
                None,
                "between two"
            );
        }
        assert_eq!(day.used(976, 24 * HOUR_MS), Some(24));
        assert_eq!(day.used(975, 25 * HOUR_MS), Some(24));
        assert_eq!(day.used(2000, 26 * HOUR_MS), Some(0), "room was made");
    }
}
