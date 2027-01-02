//! The commands that an agent has handed to the person: what the terminal for one may run.

use std::sync::Arc;

use super::{Given, Sessions, TAKEN};
use crate::model::api::ApiError;
use crate::session::ask::Want;
use crate::session::ask::run::{Command, Hands};
use crate::session::event::Author;
use crate::session::ids::{AskId, OrderId, SessionId};
use crate::session::log;
use crate::session::order::What;
use crate::session::reading::{Glance, live};
use crate::terminal::kept::Tells;
use crate::terminal::told::Word;

/// An order that somebody gives, which is none that only a terminal of the person's gives.
pub(super) fn from_outside(given: Given) -> Result<Given, ApiError> {
    let may = !given.what.is_the_daemons();
    may.then_some(given)
        .ok_or_else(|| ApiError::invalid("only a terminal of the user's says that"))
}

impl Sessions {
    /// What the open question `ask` of the session `id` wants run. Where a file that it names is another
    /// by now than `by` has read, nothing is: the question comes again with the new text.
    pub async fn to_run(
        self: &Arc<Self>,
        id: SessionId,
        ask: AskId,
        by: &str,
    ) -> Result<Command, ApiError> {
        let (of, which) = (id.clone(), ask.clone());
        let (command, changed) = self.beside(move |all| all.handed(&of, &which)).await?;
        let Some(file) = changed else {
            return Ok(command);
        };
        let again = Given {
            id: OrderId::fresh(),
            at: by.to_owned(),
            what: What::Answer {
                ask,
                value: Hands::Command(command.command).answer(),
            },
        };
        let by = Author::Owner { at: by.to_owned() };
        self.leaves(&id, by, again).await;
        let why =
            format!("{file} is another than you have read. The question comes again with it.");
        Err(ApiError::conflict(why))
    }

    /// What the terminals of this machine tell the sessions.
    pub fn told_by_terminals(self: &Arc<Self>) -> Box<Tells> {
        let sessions = Arc::clone(self);
        Box::new(move |word| Box::pin(Arc::clone(&sessions).hears_of_terminal(word)))
    }

    /// A terminal says what became of a command. Its end is waited for until the session has it: after
    /// that nobody knows of it any more.
    async fn hears_of_terminal(self: Arc<Self>, word: Word) {
        let is_end = matches!(word.what, What::Ran { .. });
        let by = Author::Owner {
            at: word.by.clone(),
        };
        let given = Given {
            id: word.id,
            at: word.by,
            what: word.what,
        };
        if !is_end {
            return self.leaves(&word.to, by, given).await;
        }
        if let Err(error) = self.order_within(TAKEN, &word.to, by, given).await {
            tracing::warn!(session = %word.to, ?error, "it does not hear how its command ended");
        }
    }

    /// The command of an open question, and the first of its files that has changed.
    fn handed(&self, id: &SessionId, ask: &AskId) -> Result<(Command, Option<String>), ApiError> {
        let events = log::read(&self.home, id, 0)?;
        let glance = Glance::of(live(&events));
        let open = glance.ask(ask);
        let open = open.ok_or_else(|| ApiError::conflict("That question is answered already."))?;
        match &open.want {
            Want::Run(command) => {
                let changed = command.changed().map(str::to_owned);
                Ok((command.clone(), changed))
            }
            _ => Err(ApiError::invalid("that question is for no terminal")),
        }
    }
}
