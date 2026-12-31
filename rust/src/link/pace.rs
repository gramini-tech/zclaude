//! How often, how long, and when again.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Links;
use super::keeper::PING;
use crate::fleet::leader;
use crate::model::time::now_ms;

/// A line that lasted this long was a good one.
const STEADY: Duration = Duration::from_secs(30);
/// How often it is looked whether the machine slept.
const AWAKE: Duration = Duration::from_secs(5);

/// What the lines are kept with. Tests are quicker.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// The wait before dialling again, doubled up to `most`.
    pub first: Duration,
    pub most: Duration,
    /// How long a machine that was reached has to reach back before it is offered a line.
    pub offer: Duration,
    /// How often the list of machines is looked at.
    pub look: Duration,
    /// How long changes are gathered before they are told.
    pub gap: Duration,
    /// How long a leader may be silent.
    pub silent: Duration,
    /// How long new versions of the store are gathered before one goes to Drive.
    pub gather: Duration,
    /// How long nobody has edited a shared file before it goes to the others.
    pub quiet: Duration,
    /// How soon a shared file is looked for again that no machine had.
    pub again: Duration,
    /// How long it is asked whether a machine may join.
    pub knock: Duration,
}

impl Pace {
    pub const USUAL: Self = Self {
        first: Duration::from_secs(1),
        most: Duration::from_mins(1),
        offer: Duration::from_secs(5),
        look: Duration::from_secs(5),
        gap: Duration::from_secs(1),
        silent: Duration::from_secs(leader::SILENT_S),
        gather: Duration::from_secs(30),
        quiet: Duration::from_secs(2),
        again: Duration::from_secs(15),
        knock: Duration::from_mins(15),
    };
}

/// How long until a machine is dialled again.
pub(super) struct Wait {
    pub(super) now: Duration,
    first: Duration,
    most: Duration,
}

impl Wait {
    pub(super) const fn of(pace: Pace) -> Self {
        Self {
            now: pace.first,
            first: pace.first,
            most: pace.most,
        }
    }

    pub(super) async fn broke_after(&mut self, stood: Duration) {
        if stood > STEADY {
            self.now = self.first;
        }
        tokio::time::sleep(self.now).await;
    }

    pub(super) fn grows(&mut self, it_showed_itself: bool) {
        self.now = if it_showed_itself {
            self.first
        } else {
            self.most.min(self.now * 2)
        };
    }
}

/// Two clocks, of which one at least counts the time that a machine sleeps.
struct Clocks {
    wall_ms: i64,
    ticks: Instant,
}

impl Clocks {
    fn now() -> Self {
        Self {
            wall_ms: now_ms(),
            ticks: Instant::now(),
        }
    }

    /// How long ago that was, by the one that counted more.
    fn ago(&self) -> Duration {
        let by_wall = now_ms().saturating_sub(self.wall_ms);
        let by_wall = Duration::from_millis(by_wall.try_into().unwrap_or_default());
        by_wall.max(self.ticks.elapsed())
    }
}

impl Links {
    /// After a sleep the lines look whole from here and are long dead: they are dialled anew.
    pub(super) async fn dial_after_sleep(self: Arc<Self>) {
        loop {
            let before = Clocks::now();
            tokio::time::sleep(AWAKE).await;
            if before.ago() > AWAKE + PING {
                let state = self.state();
                state.lines.values().for_each(|line| line.hang_up());
                drop(state);
                self.look_there_again();
            }
        }
    }
}
