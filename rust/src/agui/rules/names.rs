//! What the ids of a stream name, and what of it is open.

use std::collections::{BTreeMap, BTreeSet};

use super::{Kept, need};
use crate::agui::event::{Message, Role};

/// What an id names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Is {
    Text(Role),
    Reasoning,
    Span,
    Call,
    Step,
    Result,
    Activity,
}

#[derive(Debug, Default)]
pub(super) struct Names {
    /// What was opened in the run and not closed.
    open: BTreeSet<(Is, String)>,
    /// Every message, by its id: another one of that name would be added to it.
    known: BTreeMap<String, Is>,
}

const fn kind_of(role: Role) -> Is {
    match role {
        Role::Tool => Is::Result,
        Role::Activity => Is::Activity,
        Role::Reasoning => Is::Reasoning,
        role => Is::Text(role),
    }
}

impl Names {
    /// The messages are these and no others.
    pub(super) fn are(&mut self, messages: &[Message]) {
        let known = messages.iter().map(|m| (m.id.clone(), kind_of(m.role)));
        self.known = known.collect();
    }

    pub(super) fn is(&self, id: &str) -> Option<Is> {
        self.known.get(id).copied()
    }

    /// Something that is still open.
    pub(super) fn left(&self) -> Option<&(Is, String)> {
        self.open.first()
    }

    pub(super) fn close_all(&mut self) {
        self.open.clear();
    }

    /// The text message of that name which is open.
    pub(super) fn text(&self, id: &str) -> Result<Is, String> {
        let is = self.known.get(id).copied();
        let open = is.filter(|is| self.open.contains(&(*is, id.to_owned())));
        open.ok_or_else(|| format!("text {id} is not open"))
    }

    /// `id` is the name of a message of that kind, and of no other.
    pub(super) fn names(&mut self, is: Is, id: &str) -> Kept {
        let was = *self.known.entry(id.to_owned()).or_insert(is);
        need(was == is, || format!("{id} is {was:?} and {is:?}"))
    }

    pub(super) fn opens(&mut self, is: Is, id: &str) -> Kept {
        if matches!(is, Is::Text(_) | Is::Reasoning) {
            self.names(is, id)?;
        }
        self.begins(is, id)
    }

    pub(super) fn begins(&mut self, is: Is, id: &str) -> Kept {
        need(self.open.insert((is, id.to_owned())), || {
            format!("{is:?} {id} is open already")
        })
    }

    pub(super) fn goes_on(&self, is: Is, id: &str) -> Kept {
        need(self.open.contains(&(is, id.to_owned())), || {
            format!("{is:?} {id} is not open")
        })
    }

    pub(super) fn closes(&mut self, is: Is, id: &str) -> Kept {
        need(self.open.remove(&(is, id.to_owned())), || {
            format!("{is:?} {id} is not open")
        })
    }
}
