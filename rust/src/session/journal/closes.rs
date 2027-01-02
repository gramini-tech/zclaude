//! Asks that end without an answer.

use serde_json::Value;

use super::Journal;
use crate::session::ask::{Ask, Stops, Want, deny};
use crate::session::event::{Author, Body};
use crate::session::ids::AskId;
use crate::session::log::LogError;

impl Journal {
    /// Close an ask that nobody waits for any more.
    pub fn void(&self, id: &AskId) -> Result<(), LogError> {
        self.closes(id, |ask| match ask.want {
            Want::Permit { .. } | Want::Run(_) => deny("Nobody waits for this any more."),
            _ => Value::Null,
        })
    }

    /// Close an ask that needs no answer any more, with the reason.
    pub fn withdraw(&self, id: &AskId, why: &str) -> Result<(), LogError> {
        self.closes(id, |_| deny(why))
    }

    fn closes(&self, id: &AskId, with: impl FnOnce(&Ask) -> Value) -> Result<(), LogError> {
        let mut inner = self.lock();
        let Some(ask) = inner.glance.ask(id) else {
            return Ok(());
        };
        let value = with(ask);
        let event = inner.append(
            Body::Answered {
                ask: id.clone(),
                by: Author::Harness,
                value,
                assumed: false,
            },
            None,
        )?;
        drop(inner);
        self.grew.send_replace(event.seq);
        Ok(())
    }

    /// Close every ask that a harness waited for. Those that stop only a part of the work stay:
    /// their answer is read whenever it comes.
    pub fn void_all(&self) -> Result<(), LogError> {
        self.void_all_but(None)
    }

    /// The same, but the one that somebody goes on waiting for.
    pub fn void_all_but(&self, kept: Option<&AskId>) -> Result<(), LogError> {
        let asks = self.now().asks;
        let waited = asks.iter().filter(|a| a.stops == Stops::All);
        for ask in waited.filter(|a| Some(&a.id) != kept) {
            self.void(&ask.id)?;
        }
        Ok(())
    }
}
