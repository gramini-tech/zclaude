//! What a session that another main agent started asks of that one, beside the user, and what comes
//! back. Whoever started it may decide for it what it could decide for itself, and nothing more.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::peers::{Answered, remember};
use super::{Given, Sessions, Settled, letters, shelf};
use crate::model::api::ApiError;
use crate::native::team;
use crate::session::ask::{self, Ask};
use crate::session::block::Block;
use crate::session::event::{Author, Opened};
use crate::session::fleet::{Begun, Letter, Peer, Why};
use crate::session::ids::{AskId, OrderId, SessionId};
use crate::session::log::{self, LogError};
use crate::session::order::What;
use crate::session::reading::{Glance, Reading as _, live};

/// An answer of the one that started a session.
#[derive(Debug, Clone)]
pub struct Decision {
    pub ask: AskId,
    /// Leave, in the words of the question.
    pub allow: Option<String>,
    pub words: String,
}

fn letter(from: &SessionId, to: &Peer, ask: &Ask) -> Option<Letter> {
    let words = team::for_starter(ask)?;
    Some(Letter {
        id: OrderId(format!("{from}?{}", ask.id)),
        from: from.clone(),
        to: to.into(),
        why: Why::Asks {
            ask: ask.id.clone(),
            leave: team::leave_in(ask).map(str::to_owned),
        },
        content: vec![Block::text(words)],
    })
}

/// The answer as the question wants it. What did not go to the starter is not its to answer.
fn answer(open: &Ask, given: &Decision) -> Result<Value, &'static str> {
    let leave = team::leave_in(open);
    if let Some(words) = given.allow.as_deref() {
        let is_it = leave == Some(words);
        return is_it
            .then(|| ask::allow(0))
            .ok_or("that is not what it asks leave for");
    }
    if leave.is_some() {
        return Err("it waits for leave: give it in `allow`, or leave it to the user");
    }
    team::for_starter(open).ok_or("only the user can answer that")?;
    open.answer_in_words(&given.words)
        .ok_or("that does not answer the question")
}

impl Sessions {
    /// Leave what a session asks for the main agent that started it, each question once.
    pub(super) fn asks_starter(&self, id: &SessionId, opened: &Opened) -> Result<(), LogError> {
        let Some(begun) = &opened.begun else {
            return Ok(());
        };
        let dir = log::dir_of(&self.home, id)?;
        let open = shelf::whole(&self.home, &dir, |glance, _| glance.out().asks)?;
        let mut kept = Answered::of(&dir);
        let is_new = |ask: &&Ask| !kept.asked.contains(&ask.id);
        let new = open.iter().map(|open| &open.ask).filter(is_new);
        let new: Vec<Letter> = new.filter_map(|ask| letter(id, &begun.by, ask)).collect();
        // One that is not open any more never is again.
        kept.asked = open.iter().map(|open| open.ask.id.clone()).collect();
        self.sends(&new, &kept, &dir)
    }

    fn sends(&self, new: &[Letter], kept: &Answered, dir: &Path) -> Result<(), LogError> {
        if new.is_empty() {
            return Ok(());
        }
        for letter in new {
            letters::keep(&self.home, letter)?;
        }
        remember(kept, dir)?;
        self.letters.notify_one();
        Ok(())
    }

    /// Give a session here the answer of `by`, which says that it started it.
    pub async fn settles(
        self: &Arc<Self>,
        to: &SessionId,
        by: Peer,
        (id, decision): (OrderId, Decision),
    ) -> Result<Option<Settled>, ApiError> {
        let (of, whose, ask) = (to.clone(), by.clone(), decision.ask.clone());
        let ruled = move |all: &Arc<Self>| all.ruled(&of, &whose, &decision);
        let value = self.beside(ruled).await?;
        let given = Given {
            id,
            at: String::new(),
            what: What::Answer { ask, value },
        };
        self.order(to, Author::Peer(by), given).await
    }

    /// What `by` has decided, if it is its to decide.
    fn ruled(&self, id: &SessionId, by: &Peer, given: &Decision) -> Result<Value, ApiError> {
        let begun = self.opened(id)?.begun;
        let is_starter =
            |begun: &Begun| (&begun.by.machine, &begun.by.session) == (&by.machine, &by.session);
        if !begun.as_ref().is_some_and(is_starter) {
            return Err(ApiError::invalid(
                "only who started it, and the user, can answer what it asks",
            ));
        }
        let events = log::read(&self.home, id, 0)?;
        let glance = Glance::of(live(&events));
        let open = glance.ask(&given.ask);
        let open = open.ok_or_else(|| ApiError::invalid("that question is answered already"))?;
        answer(open, given).map_err(ApiError::invalid)
    }
}
