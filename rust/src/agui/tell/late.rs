//! A session told from somewhere in the middle.

use super::{Past, Teller};
use crate::session::event::Event;

impl Teller {
    /// Take in an event that is not told: a reader that begins behind it has to know where the session
    /// stands.
    pub fn past(&mut self, event: &Event, past: Past<'_>) {
        self.stream.at(event);
        self.now.take(event, past);
        self.talk.past(event);
    }

    /// What goes on from the events that were not told: the calls that run, the questions that are open,
    /// who is at work and at what.
    pub fn begins(&mut self) {
        self.talk.still_run(self.now.glance.running().keys());
        for asked in self.talk.still_asked() {
            self.stream.at(&asked);
            self.talk
                .event(&asked, self.now.glance.list(), &mut self.stream);
        }
        let call = |id: &_| self.talk.replies.call(id);
        self.agents
            .follow(&self.now.glance, ("", call), &mut self.stream);
        self.steps.follow(self.now.glance.list(), &mut self.stream);
    }
}
