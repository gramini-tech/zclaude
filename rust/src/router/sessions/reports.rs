//! What a child says to its parent: its answer, and what it asks on its way.

use std::sync::Arc;

use super::{Given, Sessions};
use crate::model::pool::beside;
use crate::native::team::{self, Answer};
use crate::session::event::{Author, Body, Event, Opened};
use crate::session::ids::{ItemId, OrderId, SessionId};
use crate::session::log;
use crate::session::order::What;
use crate::session::reading::{Glance, live};

/// Whether the child has come to the end of a turn, and to no new one since.
fn has_answered(events: &[&Event]) -> bool {
    let mut last = events.iter().rev();
    let last = last.find(|event| matches!(event.body, Body::Ended { .. } | Body::Said { .. }));
    last.is_some_and(|event| matches!(event.body, Body::Ended { .. }))
}

/// Whether the parent waits for the child.
fn waits_for(theirs: &Glance, child: &SessionId) -> bool {
    theirs
        .list()
        .children()
        .get(child)
        .is_some_and(|c| c.at_work)
}

fn has_heard(theirs: &[Event], item: &ItemId) -> bool {
    let mut said = theirs.iter();
    said.any(|event| matches!(&event.body, Body::Said { id, .. } if id == item))
}

impl Sessions {
    /// Say to a child's parent what the child answered, if it has and the parent waits for it.
    /// Called whenever that may have come true: the answer has the number of the turn's end, so
    /// the parent hears it once. What the child asks on its way is passed on in the same manner, and
    /// so is what it does once that is answered.
    pub(super) fn report(self: &Arc<Self>, child: &SessionId) {
        if let Err(error) = self.try_report(child) {
            tracing::error!(session = %child, %error, "its answer was not passed on");
        }
    }

    fn try_report(self: &Arc<Self>, child: &SessionId) -> Result<(), log::LogError> {
        self.learn(child, &self.line(child))?;
        let opened = log::ends(&log::dir_of(&self.home, child)?, 0)?.0;
        if let Some(parent) = &opened.parent {
            return self.report_to(parent, child, &opened);
        }
        self.asks_starter(child, &opened)?;
        self.answer_peers(child, &opened)
    }

    fn report_to(
        self: &Arc<Self>,
        parent: &SessionId,
        child: &SessionId,
        opened: &Opened,
    ) -> Result<(), log::LogError> {
        // Before its answer: whoever reads that finds the list as it is by then.
        self.tell_lead(child, parent)?;
        let events = log::read(&self.home, child, 0)?;
        self.tell_news(child, parent, opened, &live(&events))
    }

    fn tell_news(
        self: &Arc<Self>,
        child: &SessionId,
        parent: &SessionId,
        opened: &Opened,
        events: &[&Event],
    ) -> Result<(), log::LogError> {
        if team::questions(child, "", events).is_empty() && !has_answered(events) {
            return Ok(());
        }
        let theirs = log::read(&self.home, parent, 0)?;
        let glance = Glance::of(live(&theirs));
        let Some(name) = glance.list().children().get(child).map(|one| &one.name) else {
            return Ok(());
        };
        let mut news = team::questions(child, name, events);
        let others = team::of_others(glance.list(), child, &opened.cwd);
        news.extend(team::answer(opened, name, events, &others));
        if !waits_for(&glance, child) && !team::follows_an_answer(events) {
            return Ok(());
        }
        news.retain(|one| !has_heard(&theirs, &one.id));
        for one in news {
            self.pass_on(child, parent, &one);
        }
        Ok(())
    }

    fn pass_on(self: &Arc<Self>, child: &SessionId, parent: &SessionId, answer: &Answer) {
        let given = Given {
            id: OrderId(answer.id.0.clone()),
            at: String::new(),
            what: What::Say {
                content: answer.content.clone(),
            },
        };
        let by = Author::Session {
            session: child.clone(),
        };
        if self.hand(parent, by, given) {
            tracing::info!(session = %child, %parent, "told what it says");
        }
    }

    /// Leave an order for a session and have somebody there who takes it; whether it is new.
    pub(super) fn hand(self: &Arc<Self>, to: &SessionId, by: Author, given: Given) -> bool {
        let line = self.line(to);
        // Nobody waits to hear that it was taken; the order stays until it is.
        let is_new = line.leave(by, given);
        is_new.then(|| self.ensure_worker(to, &line));
        is_new
    }

    /// The same beside everything else, since it reads two logs.
    pub(super) fn report_soon(self: &Arc<Self>, child: &SessionId) {
        let (sessions, child) = (Arc::clone(self), child.clone());
        beside(move || sessions.report(&child));
    }
}
