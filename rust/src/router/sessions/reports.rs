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

/// Whether the parent with these events waits for the child.
fn waits_for(theirs: &[Event], child: &SessionId) -> bool {
    let glance = Glance::of(live(theirs));
    glance.children().get(child).is_some_and(|c| c.at_work)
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
        let opened = log::ends(&log::dir_of(&self.home, child)?, 0)?.0;
        let Some(parent) = &opened.parent else {
            return Ok(());
        };
        let events = log::read(&self.home, child, 0)?;
        self.tell_news(child, parent, &opened, &live(&events))
    }

    fn tell_news(
        self: &Arc<Self>,
        child: &SessionId,
        parent: &SessionId,
        opened: &Opened,
        events: &[&Event],
    ) -> Result<(), log::LogError> {
        let mut news = team::questions(child, events);
        let answer = team::answer(opened, events);
        let ended = answer.as_ref().map(|answer| answer.id.clone());
        news.extend(answer);
        if news.is_empty() {
            return Ok(());
        }
        let theirs = log::read(&self.home, parent, 0)?;
        if !waits_for(&theirs, child) && !team::follows_an_answer(events) {
            return Ok(());
        }
        news.retain(|one| !has_heard(&theirs, &one.id));
        for one in news {
            if self.pass_on(child, parent, &one) && Some(&one.id) == ended.as_ref() {
                self.learn(events, &one.id);
            }
        }
        Ok(())
    }

    fn pass_on(self: &Arc<Self>, child: &SessionId, parent: &SessionId, answer: &Answer) -> bool {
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
        let line = self.line(parent);
        // Nobody waits to hear that it was taken; the order stays until it is.
        let is_new = line.leave(by, given);
        if is_new {
            tracing::info!(session = %child, %parent, "told what it says");
            self.ensure_worker(parent, &line);
        }
        is_new
    }

    /// The same beside everything else, since it reads two logs.
    pub(super) fn report_soon(self: &Arc<Self>, child: &SessionId) {
        let (sessions, child) = (Arc::clone(self), child.clone());
        beside(move || sessions.report(&child));
    }
}
