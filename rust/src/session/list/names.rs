//! What an item is called on another session's list. At home it is `i3`; whoever leads calls it
//! `a/i3`; and a child calls the lead's own `lead/i3` and another child's as the lead does. And who
//! those others are.

use std::collections::BTreeMap;

use super::{Added, Changed, Child, LEAD, List, ListChange, Owner};
use crate::session::ids::{ItemId, SessionId};

/// What whoever leads calls `id`, which the child `name` has said.
#[must_use]
pub fn up(name: &str, id: &ItemId) -> ItemId {
    match id.parts() {
        None => id.of_other(name),
        Some((LEAD, own)) => own.into(),
        Some(_) => id.clone(),
    }
}

/// What the child `name` calls `id`, which is the lead's name for it.
#[must_use]
pub fn down(name: &str, id: &ItemId) -> ItemId {
    match id.parts() {
        None => id.of_other(LEAD),
        Some((of, own)) if of == name => own.into(),
        Some(_) => id.clone(),
    }
}

impl Added {
    /// The same item where others are called otherwise.
    #[must_use]
    pub fn renamed(self, name: impl Fn(&ItemId) -> ItemId) -> Self {
        Self {
            needs: self.needs.iter().map(&name).collect(),
            found: self.found.as_ref().map(&name),
            from: self.from.as_ref().map(&name),
            ..self
        }
    }
}

impl ListChange {
    /// The same change where items are called otherwise.
    #[must_use]
    pub fn renamed(self, name: impl Fn(&ItemId) -> ItemId) -> Self {
        match self {
            Self::Add(add) => Self::Add(add.renamed(name)),
            Self::Set(set) => Self::Set(Changed {
                needs: set.needs.map(|ids| ids.iter().map(&name).collect()),
                before: set.before.map(|place| place.renamed(&name)),
                ..set
            }),
            other => other,
        }
    }
}

impl List {
    #[must_use]
    pub const fn children(&self) -> &BTreeMap<SessionId, Child> {
        &self.children
    }

    /// Whether somebody leads the session that this is the list of.
    #[must_use]
    pub const fn is_a_childs(&self) -> bool {
        self.parent.is_some()
    }

    /// The last event of `name`'s log that was heard here.
    #[must_use]
    pub fn heard(&self, name: &str) -> u64 {
        self.heard.get(name).copied().unwrap_or_default()
    }

    /// How whoever owns something is called here: a child by its letter.
    #[must_use]
    pub fn name_of(&self, owner: &Owner) -> &str {
        match owner {
            Owner::Child(id) => self.children.get(id).map_or("", |child| &child.name),
            Owner::Here | Owner::Team => LEAD,
        }
    }

    pub(super) fn owner_of(&self, id: &ItemId) -> Owner {
        let Some((prefix, _)) = id.parts() else {
            return Owner::Here;
        };
        let mut children = self.children.iter();
        children
            .find(|(_, child)| child.name == prefix)
            .map_or(Owner::Team, |(id, _)| Owner::Child(id.clone()))
    }

    /// The child that is called `name` here, by its letter or its id.
    #[must_use]
    pub fn child(&self, name: &str) -> Option<&SessionId> {
        let mut all = self.children.iter();
        all.find(|(id, child)| child.name == name || id.as_str() == name)
            .map(|(id, _)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_goes_up_and_comes_back() {
        for (own, theirs) in [("i3", "a/i3"), ("lead/i7", "i7"), ("b/i2", "b/i2")] {
            assert_eq!(up("a", &own.into()), theirs.into());
            assert_eq!(down("a", &theirs.into()), own.into());
        }
        let add = ListChange::Add(Added {
            needs: vec!["i1".into(), "lead/i7".into()],
            from: Some("b/i2".into()),
            ..Added::new("x")
        });
        let ListChange::Add(added) = add.renamed(|id| up("a", id)) else {
            panic!();
        };
        assert_eq!(added.needs, ["a/i1".into(), "i7".into()]);
        assert_eq!(added.from, Some("b/i2".into()));
    }
}
