//! Between the sessions here and the inbox: in whose logs there is something new, and what the person
//! wrote to them there.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use super::{Given, Sessions, locked};
use crate::session::event::Author;
use crate::session::ids::SessionId;

/// The sessions whose logs have grown, until somebody has read them.
#[derive(Default)]
pub(super) struct Written {
    all: Mutex<BTreeSet<SessionId>>,
    new: Notify,
}

impl Written {
    pub(super) fn add(&self, id: &SessionId) {
        if locked(&self.all).insert(id.clone()) {
            self.new.notify_one();
        }
    }
}

impl Sessions {
    /// The sessions in whose logs something was written since this was asked last.
    pub async fn written(&self) -> Vec<SessionId> {
        loop {
            let all = std::mem::take(&mut *locked(&self.written.all));
            if !all.is_empty() {
                return all.into_iter().collect();
            }
            self.written.new.notified().await;
        }
    }

    /// Leave an order for a session, which takes it when it can. One that lies there already, or
    /// is in its log, has no second effect.
    pub async fn leaves(self: &Arc<Self>, to: &SessionId, by: Author, given: Given) {
        let to = to.clone();
        self.beside(move |all| all.hand(&to, by, given)).await;
    }

    /// The same for something to know, for which nobody is started: where no worker is there, it
    /// stands in the log for the next one.
    pub async fn lets_know(self: &Arc<Self>, to: &SessionId, by: Author, given: Given) {
        let to = to.clone();
        self.beside(move |all| {
            let line = all.line(&to);
            let is_there = line.worker.borrow().is_there;
            if line.leave(by, given) && !is_there {
                all.write_down(&to, &line);
            }
        })
        .await;
    }
}
