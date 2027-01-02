//! What a conversation is called, whose it is, and how the person keeps it.

use serde::Serialize;

use super::{Rank, Room, newer};
use crate::inbox::channels::Channel;
use crate::inbox::post::{Kept, Post, RoomId, What};
use crate::session::ids::SessionId;

/// A session that is, or was, the agent of the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Began {
    pub session: SessionId,
    pub machine: String,
    pub project: Option<String>,
    pub from: Option<String>,
}

impl Room {
    pub(super) fn is_called(&mut self, post: &Post, rank: Rank) {
        match &post.what {
            What::Began {
                session,
                title,
                project,
                machine,
                from,
                ..
            } => {
                let began = Began {
                    session: session.clone(),
                    machine: machine.clone(),
                    project: project.clone(),
                    from: from.clone(),
                };
                self.began.insert(rank.clone(), began);
                newer(&mut self.title, rank, title.clone());
            }
            What::Titled { title } => newer(&mut self.title, rank, title.clone()),
            What::Room { room } => newer(&mut self.kept, rank, room.clone()),
            _ => {}
        }
    }

    /// The session that speaks in it now.
    #[must_use]
    pub fn agent(&self) -> Option<&Began> {
        self.began.values().next_back()
    }

    #[must_use]
    pub fn kept(&self) -> Kept {
        let kept = self.kept.as_ref();
        kept.map(|(_, kept)| kept.clone()).unwrap_or_default()
    }

    /// How the session came into it, if it has ever been its agent.
    #[must_use]
    pub fn began_by(&self, session: &SessionId) -> Option<&Began> {
        self.began.values().find(|began| began.session == *session)
    }

    /// Whether the session has ever been its agent.
    #[must_use]
    pub fn has(&self, session: &SessionId) -> bool {
        self.began_by(session).is_some()
    }

    /// Who hears what the person says in it to nobody by name.
    #[must_use]
    pub fn listener(&self, id: &RoomId) -> Option<SessionId> {
        if Channel::of(id).is_some() {
            return None;
        }
        if id.is_group() {
            return self.kept().members.first().cloned();
        }
        let agent = self.agent().map(|began| began.session.clone());
        // One that has not said a word is called like its conversation.
        Some(agent.unwrap_or_else(|| SessionId(id.0.clone())))
    }
}
