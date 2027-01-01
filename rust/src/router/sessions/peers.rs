//! What a session has to do with main agents that do not lead it: words of theirs, and the answer
//! that goes back to them by itself.

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Given, Sessions, Settled, letters, shelf};
use crate::harness::{Harness, seen};
use crate::model::api::ApiError;
use crate::model::store::write_atomic;
use crate::native::team::peer::{self, Reply};
use crate::session::event::{Author, Event, Opened};
use crate::session::fleet::{Letter, Peer, Why};
use crate::session::ids::{AskId, OrderId, SessionId};
use crate::session::log::{self, LogError};
use crate::session::options::Chosen;
use crate::session::reading::live;

/// Beside a session's log: how far those that asked it have been answered.
const ANSWERED: &str = "answered.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Answered {
    /// Whoever asked up to this event waits for nothing more.
    upto: u64,
    /// The end of the last turn that was told.
    told: u64,
    /// The open questions that went to the one that started it.
    #[serde(default)]
    pub(super) asked: Vec<AskId>,
}

impl Answered {
    pub(super) fn of(dir: &Path) -> Self {
        let read = std::fs::read(dir.join(ANSWERED)).ok();
        let read = read.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        read.unwrap_or_default()
    }

    fn after(self, reply: &Reply) -> Self {
        let asked = reply.to.iter().map(|(at, _)| *at).max();
        Self {
            upto: asked.filter(|_| reply.is_last).unwrap_or(self.upto),
            told: reply.seq,
            asked: self.asked,
        }
    }
}

fn letter(from: &SessionId, to: &Peer, reply: &Reply) -> Letter {
    Letter {
        id: OrderId(format!("{from}#{}", reply.seq)),
        from: from.clone(),
        to: to.into(),
        why: Why::Answer {
            ended: reply.ended.clone(),
        },
        content: reply.content.clone(),
    }
}

/// Remember it beside the log in `dir`.
pub(super) fn remember(answered: &Answered, dir: &Path) -> std::io::Result<()> {
    let kept = serde_json::to_vec(answered).unwrap_or_default();
    write_atomic(&dir.join(ANSWERED), &kept, 0o600)
}

impl Sessions {
    /// What a session has to say by now to those that asked it, and how far it had answered.
    fn owes(&self, opened: &Opened, dir: &Path) -> Result<Option<(Answered, Reply)>, LogError> {
        let asked_at = shelf::whole(&self.home, dir, |glance, _| glance.peer_asked_at())?;
        let answered = Answered::of(dir);
        if asked_at <= answered.upto {
            return Ok(None);
        }
        let events = seen::read(&self.home, &self.env, &opened.id)?;
        let events: Vec<&Event> = live(&events);
        let harness = crate::harness::find(&opened.harness);
        let logs_its_work = harness.is_some_and(Harness::logs_its_work);
        let reply = peer::reply(opened, &events, answered.upto, logs_its_work);
        let reply = reply.filter(|reply| reply.seq > answered.told);
        Ok(reply.map(|reply| (answered, reply)))
    }

    /// Leave the answer of a session for the main agents that wait for it, once it has one.
    pub(super) fn answer_peers(&self, id: &SessionId, opened: &Opened) -> Result<(), LogError> {
        let dir = log::dir_of(&self.home, id)?;
        let Some((answered, reply)) = self.owes(opened, &dir)? else {
            return Ok(());
        };
        for (_, to) in &reply.to {
            letters::keep(&self.home, &letter(id, to, &reply))?;
        }
        remember(&answered.after(&reply), &dir)?;
        self.letters.notify_one();
        Ok(())
    }

    /// Give a session here the words of a main agent; `None`: they wait, and nobody has them yet.
    pub async fn hears(
        self: &Arc<Self>,
        to: &SessionId,
        by: Peer,
        given: Given,
    ) -> Result<Option<Settled>, ApiError> {
        let of = to.clone();
        let opened = self.beside(move |all| all.opened(&of)).await?;
        if let Some(parent) = opened.parent {
            return Err(ApiError::invalid(format!(
                "It is a child: write to its lead, session {parent}."
            )));
        }
        self.order(to, Author::Peer(by), given).await
    }

    /// The session of a main agent and what it is set to, for one that it starts or writes to.
    pub async fn main_agent(
        self: &Arc<Self>,
        id: &SessionId,
    ) -> Result<(Opened, Chosen), ApiError> {
        let id = id.clone();
        let read = move |all: &Arc<Self>| -> Result<(Opened, Chosen), ApiError> {
            let dir = log::dir_of(&all.home, &id)?;
            let chosen = shelf::whole(&all.home, &dir, |_, chosen| chosen.clone())?;
            Ok((all.opened(&id)?, chosen))
        };
        let (opened, chosen) = self.beside(read).await?;
        if opened.parent.is_some() {
            return Err(ApiError::invalid(
                "Only your lead speaks with other main agents: say in your answer what is wanted of them.",
            ));
        }
        Ok((opened, chosen))
    }
}
