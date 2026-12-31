//! What somebody types at the screen, which is also a sign that they are there.

use std::time::{Duration, Instant};

use super::{Screen, TICK};
use crate::deck::Out;
use crate::deck::calls::Job;
use crate::ui::prompt::Io;

/// How often the daemon hears that somebody is at the keyboard.
const SIGNS: Duration = Duration::from_secs(30);

impl Screen {
    /// What was typed within a tick, empty at the end of the input, and when that is. What arrived
    /// meanwhile is taken in.
    pub(super) fn typed(&mut self, io: &mut Io<'_>) -> (Option<String>, Instant) {
        let typed = (io.read)(Some(TICK));
        let now = Instant::now();
        if typed.is_some() {
            self.is_used(now);
        }
        self.receive(now);
        (typed, now)
    }

    pub(super) fn line(&mut self, line: &str, now: Instant) -> Vec<Out> {
        self.is_used(now);
        self.deck.line(line, now)
    }

    fn is_used(&mut self, now: Instant) {
        if self.used.is_none_or(|at| now.duration_since(at) >= SIGNS) {
            self.used = Some(now);
            // Without the thread the screen says so itself with the next order.
            let _ = self.jobs.send(Job::Here(self.home.clone()));
        }
    }
}
