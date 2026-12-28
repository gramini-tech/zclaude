//! The right time. This machine's clock belongs to the machine: it is never set, and it may be
//! wrong. How far it is off is asked of time servers when the daemon or a session's worker starts,
//! every hour from then on, and at once when the clock has jumped. One process asks for all of them:
//! the answer is kept in a file. [`time::now_ms`] adds it to whatever is recorded, always in UTC;
//! a person's own time is only shown.

mod sntp;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;
use crate::model::time::span;
use crate::model::{settings, store, time};

/// Servers in place of the usual ones, with commas between; `off` for none.
const SERVERS: &str = "CDECK_TIME_SERVERS";
/// How often the file and the clock are looked at.
const TICK: Duration = Duration::from_mins(1);
const HOUR: Duration = Duration::from_hours(1);
/// A worker leaves the asking to the daemon for this long.
const GRACE: Duration = Duration::from_mins(5);
/// A process that starts takes an answer up to this age; a clock that was put right by hours since
/// then makes it look older, or not yet given.
const FRESH_MS: i64 = 2 * 3_600_000;
/// The two clocks of this machine never drift apart so fast: it slept, or its clock was set.
const JUMP_MS: u64 = 1000;
/// From here on a person is told: other programs on this machine go by the wrong time.
const TOLD_MS: i64 = 2000;

/// What the time servers said, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Measured {
    /// How far the right time is ahead of this machine's clock.
    ahead: i64,
    /// How sure that is.
    within: i64,
    /// The right time when it was asked.
    at: i64,
}

impl Measured {
    fn now(reading: sntp::Reading) -> Self {
        let mut measured = Self {
            ahead: reading.ahead / 1000,
            within: reading.within / 1000 + 1,
            at: 0,
        };
        measured.at = time::system_ms() + measured.correction();
        measured
    }

    /// What is added to the machine's clock: nothing where it may well be right.
    const fn correction(&self) -> i64 {
        if self.ahead.abs() <= self.within {
            0
        } else {
            self.ahead
        }
    }

    fn age_ms(&self) -> i64 {
        time::system_ms() + self.correction() - self.at
    }

    fn is_fresh(&self) -> bool {
        (-1000..FRESH_MS).contains(&self.age_ms())
    }
}

fn file(home: &Home) -> PathBuf {
    home.root().join("clock.json")
}

fn kept(home: &Home) -> Option<Measured> {
    let text = std::fs::read_to_string(file(home)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Go by what was last measured on this machine, if that is not long ago. Every process begins so.
pub fn take_up(env: &Env) {
    let home = Home::from_env(env).ok();
    if let Some(measured) = home.and_then(|home| fresh(&home)) {
        time::correct(measured.correction());
    }
}

fn fresh(home: &Home) -> Option<Measured> {
    kept(home).filter(Measured::is_fresh)
}

/// The servers that this machine asks: by the environment, else by cdeck's settings.
fn servers(home: &Home, env: &Env) -> Vec<String> {
    #[derive(Deserialize)]
    struct Usual {
        servers: Vec<String>,
    }
    let settings = settings::read(home);
    let Some(chosen) = env.pick(SERVERS).or_else(|| settings.get(SERVERS)) else {
        let usual = serde_json::from_str::<Usual>(include_str!("../assets/time.json"));
        return usual.map(|usual| usual.servers).unwrap_or_default();
    };
    let names = chosen.split(',').map(str::trim);
    names
        .filter(|name| !name.is_empty() && *name != "off")
        .map(str::to_owned)
        .collect()
}

/// Who looks after the time here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keeper {
    Daemon,
    Worker,
}

/// When the servers are to be asked.
#[derive(Debug)]
struct Due {
    grace: Duration,
    /// Since when a new answer is wanted.
    wanted: Option<Instant>,
    /// When the last question went without an answer, and how long is waited after it.
    failed: Option<(Instant, Duration)>,
}

impl Due {
    /// The daemon asks as it starts; a worker where nothing is known that is not old.
    fn begin(keeper: Keeper, is_known: bool, now: Instant) -> Self {
        let is_sure = keeper == Keeper::Worker && is_known;
        Self {
            grace: Duration::ZERO,
            wanted: Some(if is_sure { now + HOUR } else { now }),
            failed: None,
        }
    }

    fn is(&self, now: Instant) -> bool {
        let is_wanted = self.wanted.is_some_and(|at| now >= at + self.grace);
        is_wanted && self.failed.is_none_or(|(at, pause)| now >= at + pause)
    }

    /// There is an answer, whoever asked.
    fn has_answer(&mut self, now: Instant) {
        self.wanted = Some(now + HOUR);
        self.failed = None;
    }

    /// Nobody answered: longer and longer pauses, up to an hour.
    fn has_none(&mut self, now: Instant) {
        let pause = self.failed.map_or(TICK, |(_, pause)| (pause * 2).min(HOUR));
        self.failed = Some((now, pause));
    }

    /// The clock has jumped: what was measured before may no longer hold.
    fn has_jumped(&mut self, now: Instant) {
        self.wanted = Some(now);
        self.failed = None;
    }
}

/// Whether the machine's clock went further, or less far, than time did.
fn has_jumped(clock_ms: i64, time: Duration) -> bool {
    let time = i64::try_from(time.as_millis()).unwrap_or(i64::MAX);
    clock_ms.abs_diff(time) > JUMP_MS
}

/// Keep the right time for as long as this process runs. Nothing waits for it.
pub fn begin(home: &Home, env: &Env, keeper: Keeper) {
    let servers = servers(home, env);
    if !servers.is_empty() {
        tokio::spawn(keep(home.clone(), servers, keeper));
    }
}

async fn keep(home: Home, servers: Vec<String>, keeper: Keeper) {
    let of = home.clone();
    let last = blocking(move || fresh(&of)).await;
    let mut watch = Watch {
        due: Due::begin(keeper, last.is_some(), Instant::now()),
        home,
        servers,
        last,
    };
    loop {
        watch.looks().await;
        if keeper == Keeper::Worker {
            watch.due.grace = GRACE;
        }
        let (clock, time) = (time::system_ms(), Instant::now());
        tokio::time::sleep(TICK).await;
        if has_jumped(time::system_ms() - clock, time.elapsed()) {
            watch.due.has_jumped(Instant::now());
        }
    }
}

/// What a process that keeps the time knows of it.
struct Watch {
    home: Home,
    servers: Vec<String>,
    /// What it goes by.
    last: Option<Measured>,
    due: Due,
}

impl Watch {
    /// Go by what another process has measured since, else ask where that is due.
    async fn looks(&mut self) {
        let home = self.home.clone();
        let known = blocking(move || kept(&home)).await;
        if let Some(measured) = known.filter(|_| known != self.last) {
            self.goes_by(measured);
        }
        if self.due.is(Instant::now()) {
            self.asks().await;
        }
    }

    fn goes_by(&mut self, measured: Measured) {
        time::correct(measured.correction());
        self.last = Some(measured);
        self.due.has_answer(Instant::now());
    }

    /// Ask the servers, go by what they say, and keep it for the others.
    async fn asks(&mut self) {
        let Some(reading) = sntp::ask_all(&self.servers).await else {
            tracing::info!(
                "no two time servers agreed on the time; this machine's clock is not checked"
            );
            return self.due.has_none(Instant::now());
        };
        let measured = Measured::now(reading);
        say(&measured, self.last.as_ref());
        self.goes_by(measured);
        let (path, text) = (file(&self.home), json!(measured).to_string());
        if let Err(error) = blocking(move || store::write_text_atomic(&path, &text, 0o600)).await {
            tracing::warn!(%error, "how far the clock is off is not kept");
        }
    }
}

/// Into the program's log: a warning when a clock that was right is found wrong.
fn say(measured: &Measured, last: Option<&Measured>) {
    let (ahead_ms, within_ms) = (measured.ahead, measured.within);
    let is_off = |one: &Measured| one.correction().abs() >= TOLD_MS;
    if is_off(measured) && !last.is_some_and(is_off) {
        tracing::warn!(
            ahead_ms,
            within_ms,
            "this machine's clock is wrong; what is recorded here is corrected"
        );
    } else {
        tracing::info!(ahead_ms, within_ms, "the time is checked");
    }
}

/// How this machine's clock stands, as every surface says it: `is_well` where nobody has to know.
#[must_use]
pub fn status(home: &Home) -> Value {
    standing(kept(home).as_ref())
}

fn standing(measured: Option<&Measured>) -> Value {
    let Some(measured) = measured.filter(|one| one.is_fresh()) else {
        let says =
            "not checked lately: no two time servers agreed, so the machine's own clock counts";
        return json!({ "is_well": false, "says": says });
    };
    let off = measured.correction();
    let ago = span(measured.age_ms().unsigned_abs());
    let within = measured.within;
    let says = if off.abs() < TOLD_MS {
        let is = measured.ahead.abs();
        format!("{is} ms off by the time servers (within {within} ms), checked {ago} ago")
    } else {
        let (far, way) = (
            span(off.unsigned_abs()),
            if off > 0 { "behind" } else { "ahead" },
        );
        format!(
            "the machine's clock is {far} {way}. What cdeck records is corrected; other programs here go by the wrong time"
        )
    };
    json!({
        "is_well": off.abs() < TOLD_MS, "says": says,
        "ahead_ms": measured.ahead, "within_ms": within, "at_ms": measured.at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(ahead: i64, age_ms: i64) -> Measured {
        let mut one = Measured {
            ahead,
            within: 30,
            at: 0,
        };
        one.at = time::system_ms() + one.correction() - age_ms;
        one
    }

    #[test]
    fn a_clock_that_may_be_right_is_left_alone() {
        assert_eq!(measured(30, 0).correction(), 0);
        assert_eq!(measured(-30, 0).correction(), 0);
        assert_eq!(measured(31, 0).correction(), 31);
        assert_eq!(measured(-7_200_000, 0).correction(), -7_200_000);
    }

    #[test]
    fn an_old_answer_is_not_taken_up_nor_one_from_before_the_clock_was_put_right() {
        assert!(measured(3_600_000, 60_000).is_fresh());
        assert!(!measured(0, FRESH_MS + 60_000).is_fresh());
        // Three hours behind when it was asked; then somebody set the clock.
        let mut before = measured(3 * 3_600_000, 0);
        before.at -= 3 * 3_600_000;
        assert!(!before.is_fresh());
    }

    #[test]
    fn the_servers_are_asked_by_the_hour_after_a_jump_and_less_often_when_silent() {
        let now = Instant::now();
        assert!(!Due::begin(Keeper::Worker, true, now).is(now));
        assert!(Due::begin(Keeper::Worker, false, now).is(now));
        let mut due = Due::begin(Keeper::Daemon, true, now);
        assert!(due.is(now));
        due.has_none(now);
        assert!(!due.is(now) && due.is(now + TICK));
        due.has_none(now);
        assert!(!due.is(now + TICK) && due.is(now + TICK * 2));
        for _ in 0..20 {
            due.has_none(now);
        }
        assert!(due.is(now + HOUR), "never longer than an hour");
        due.has_answer(now);
        assert!(!due.is(now + HOUR / 2) && due.is(now + HOUR));
        due.grace = GRACE;
        assert!(!due.is(now + HOUR), "a worker lets the daemon ask");
        due.has_jumped(now);
        assert!(!due.is(now) && due.is(now + GRACE));
    }

    #[test]
    fn a_clock_that_was_set_or_a_sleep_is_seen() {
        assert!(!has_jumped(60_020, TICK));
        assert!(has_jumped(3_660_000, TICK));
        assert!(has_jumped(-3_540_000, TICK));
    }

    #[test]
    fn a_person_is_told_of_a_wrong_clock_and_of_one_that_nobody_checked() {
        let says = |one: Option<&Measured>| {
            let said = standing(one);
            (
                said["is_well"] == true,
                said["says"].as_str().unwrap().to_owned(),
            )
        };
        let (is_well, text) = says(Some(&measured(8, 120_000)));
        assert!(
            is_well && text.contains("8 ms off") && text.contains("2 min ago"),
            "{text}"
        );
        let (is_well, text) = says(Some(&measured(180_000, 0)));
        assert!(!is_well && text.contains("3 min behind"), "{text}");
        let (is_well, text) = says(Some(&measured(-180_000, 0)));
        assert!(!is_well && text.contains("3 min ahead"), "{text}");
        assert!(!says(None).0 && says(None).1.contains("not checked"));
    }

    #[test]
    fn the_servers_can_be_named_or_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let of = |value: &str| servers(&home, &Env::from_pairs([(SERVERS, value)]));
        assert_eq!(of("a.example, b.example"), ["a.example", "b.example"]);
        assert_eq!(of("off"), Vec::<String>::new());
        assert!(servers(&home, &Env::default()).len() > 2);
    }
}
