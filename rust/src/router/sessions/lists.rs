//! The lists of a team, as the daemon has to do with them: it brings what a child does with its own
//! to whoever leads it, and learns from how the work on it ended.

use std::cmp::Ordering;
use std::sync::Arc;

use super::{Given, Line, Sessions, locked};
use crate::model::pool::beside;
use crate::model::time::now_ms;
use crate::router::placing;
use crate::session::event::{Author, Body, Event};
use crate::session::ids::{OrderId, SessionId};
use crate::session::list::saved;
use crate::session::log::{self, LogError};
use crate::session::order::What;
use crate::session::reading::live;

/// What a line knows of its session without its log.
#[derive(Debug, Default)]
pub(super) struct Sign {
    /// When its worker last said anything, or that something runs.
    pub at_ms: u64,
    /// The last change of its list.
    list: u64,
    /// Up to there its ended work is on record.
    learnt: u64,
}

/// A change that the session itself has made; what it only heard of another's is not its to tell.
fn own_change(event: &Event, child: &SessionId) -> Option<(Author, Given)> {
    let Body::Listed(listed) = &event.body else {
        return None;
    };
    if listed.heard.is_some() {
        return None;
    }
    let given = Given {
        id: OrderId(format!("{child}#{}", event.seq)),
        at: String::new(),
        what: What::List {
            item: Some(listed.item.clone()),
            change: Box::new(listed.change.clone()),
            of: listed.by.clone(),
            heard: Some(event.seq),
        },
    };
    let by = Author::Session {
        session: child.clone(),
    };
    Some((by, given))
}

impl Line {
    pub(super) fn shows_life(&self) {
        locked(&self.sign).at_ms = now_ms().unsigned_abs();
    }

    /// Something runs in its worker, or does no more.
    pub(super) fn is_busy(&self, is_busy: bool) {
        self.shows_life();
        self.worker.send_if_modified(|worker| {
            worker.is_busy = is_busy;
            false
        });
    }

    /// Its last sign of life. What runs there is one for as long as its stream is up.
    pub(super) fn sign_ms(&self) -> u64 {
        let worker = *self.worker.borrow();
        if worker.is_there && worker.is_busy {
            self.shows_life();
        }
        locked(&self.sign).at_ms
    }
}

impl Sessions {
    /// A worker has said that its list is at event `list`.
    pub(super) fn heard_of_list(self: &Arc<Self>, id: &SessionId, line: &Line, list: u64) {
        let before = {
            line.shows_life();
            std::mem::replace(&mut locked(&line.sign).list, list)
        };
        let (all, id) = (Arc::clone(self), id.clone());
        match list.cmp(&before) {
            Ordering::Equal => {}
            Ordering::Greater => beside(move || warned(&id, all.tell_list(&id))),
            // It went back behind what it had heard.
            Ordering::Less => beside(move || warned(&id, all.tell_again(&id))),
        }
    }

    /// Tell whoever leads `child` each change of its list that is not in the lead's log yet.
    fn tell_list(self: &Arc<Self>, child: &SessionId) -> Result<(), LogError> {
        match log::ends(&log::dir_of(&self.home, child)?, 0)?.0.parent {
            Some(parent) => self.tell_lead(child, &parent),
            None => Ok(()),
        }
    }

    pub(super) fn tell_lead(
        self: &Arc<Self>,
        child: &SessionId,
        lead: &SessionId,
    ) -> Result<(), LogError> {
        let theirs = saved::load(&self.home, lead)?.list;
        // Whoever does not know the child any more, after a rewind, is told nothing of it.
        let heard = theirs.children().get(child);
        let heard = heard.map_or(u64::MAX, |one| theirs.heard(&one.name));
        let events = log::read(&self.home, child, heard)?;
        let changes = events.iter().filter_map(|event| own_change(event, child));
        changes.for_each(|(by, given)| {
            self.hand(lead, by, given);
        });
        Ok(())
    }

    fn tell_again(self: &Arc<Self>, lead: &SessionId) -> Result<(), LogError> {
        let list = saved::load(&self.home, lead)?.list;
        let mut children = list.children().keys();
        children.try_for_each(|child| self.tell_list(child))
    }

    /// Put on record how the items ended that are over since the last time.
    pub(super) fn learn(&self, id: &SessionId, line: &Line) -> Result<(), LogError> {
        let list = saved::load(&self.home, id)?.list;
        let newest = list.items().iter().map(|item| item.moved).max();
        let newest = newest.unwrap_or_default();
        let since = std::mem::replace(&mut locked(&line.sign).learnt, newest);
        if newest <= since {
            return Ok(());
        }
        let events = log::read(&self.home, id, 0)?;
        for one in placing::ended(&self.home, id, &live(&events), since) {
            if let Err(error) = placing::record(&self.home, &one) {
                tracing::warn!(%error, "how a piece of work ended was not put on record");
            }
        }
        Ok(())
    }
}

fn warned(id: &SessionId, told: Result<(), LogError>) {
    if let Err(error) = told {
        tracing::error!(session = %id, %error, "its list was not passed on");
    }
}
