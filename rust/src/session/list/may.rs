//! What can be said of an item, and by whom. It is asked under the log's lock, before a change is
//! written, so no caller can write one that is not allowed.

use super::product::unsettled;
use super::{Added, Changed, How, Item, List, ListChange, Owner, Stage};
use crate::model::kinds::Kind;
use crate::session::event::Author;
use crate::session::ids::ItemId;

/// Who says something, seen from the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Who {
    /// Whoever has it on its list.
    Holder,
    /// Whoever has it and is led by nobody.
    Alone,
    /// Whoever leads the holder.
    Lead,
    Person,
    Harness,
}

impl Who {
    pub const ALL: [Self; 5] = [
        Self::Holder,
        Self::Alone,
        Self::Lead,
        Self::Person,
        Self::Harness,
    ];
}

/// Why a change is not written, in the words that the model reads.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("there is no {0}")]
    Unknown(ItemId),
    #[error("{0} is there already")]
    Taken(ItemId),
    #[error("{item} is {state}, so it cannot be {to}")]
    Stage {
        item: ItemId,
        state: &'static str,
        to: &'static str,
    },
    #[error("{} needs {}: nobody could begin", way.first().map_or("it", ItemId::as_str), needs(way))]
    Circle { way: Vec<ItemId> },
    #[error("{item} {why}")]
    NotYours { item: ItemId, why: String },
}

/// `i2, which needs i3, which needs i1`
fn needs(way: &[ItemId]) -> String {
    let rest: Vec<&str> = way.iter().skip(1).map(ItemId::as_str).collect();
    rest.join(", which needs ")
}

impl ListChange {
    /// What an item becomes by it.
    const fn to(&self) -> &'static str {
        match self {
            Self::Add(_) => "added",
            Self::Start => "started",
            Self::Set(_) | Self::Noticed(_) | Self::Other(_) => "changed",
            Self::Done { .. } | Self::Close { .. } => "done",
            Self::Verify { ok: true, .. } => "verified",
            Self::Verify { ok: false, .. } => "found wanting",
            Self::Fail { .. } => "given up",
            Self::Cancel { .. } => "cancelled",
            Self::Give { .. } => "given away",
        }
    }
}

/// What stands against `who` saying `change` of `item`; `None` where nothing does.
#[must_use]
pub fn against(item: &Item, change: &ListChange, who: Who) -> Option<String> {
    let why = match change {
        ListChange::Set(set) => against_set(item, set, who),
        ListChange::Verify { ok: true, by, .. } => against_verify(by, who),
        ListChange::Done { .. } | ListChange::Fail { .. } => against_result(who),
        ListChange::Cancel { .. } => return against_end(item, who),
        ListChange::Give { to } => against_give(to, who),
        _ => None,
    };
    why.map(str::to_owned)
}

/// How hard whoever works on it thinks is the lead's to say; what was found raises it once.
const fn thinks_as_it_likes(item: &Item, set: &Changed) -> bool {
    set.effort.is_some() && (set.more.is_none() || item.raises > 0)
}

/// What an item is, and where it stands, is settled by whoever decides what is to be done, before
/// anybody works on it.
fn against_rewriting(item: &Item, set: &Changed, who: Who) -> Option<&'static str> {
    if set.text.is_none() && set.before.is_none() {
        return None;
    }
    if set.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Some("needs words: cancel it where nothing is to be done");
    }
    match who {
        Who::Holder => Some("keeps its words and its place: who leads you decides them"),
        Who::Harness => Some("keeps its words and its place: both are decided, not found"),
        _ if item.stage == Stage::Going => {
            Some("is being worked on: say in the chat what is to be otherwise")
        }
        _ => None,
    }
}

fn against_set(item: &Item, set: &Changed, who: Who) -> Option<&'static str> {
    against_rewriting(item, set, who).or_else(|| against_changing(item, set, who))
}

fn against_changing(item: &Item, set: &Changed, who: Who) -> Option<&'static str> {
    match who {
        Who::Holder if thinks_as_it_likes(item, set) => Some(
            "keeps its effort: once `more` raises it, and after that whoever leads you decides",
        ),
        Who::Harness if set.kind.is_some() || set.check.is_some() => {
            Some("keeps its kind and check: both are decided, not found")
        }
        Who::Harness => None,
        _ if set.attempt.is_some() => Some("is begun anew when its check or a verdict says so"),
        Who::Lead | Who::Person if set.status.is_some() => {
            Some("has the status that whoever works on it says: ask for it with `tell`")
        }
        Who::Holder if set.check.is_some() && item.add.check().is_some() && !item.is_own_check => {
            Some("keeps its check: who leads you decides how it is shown")
        }
        _ => None,
    }
}

const fn against_verify(by: &How, who: Who) -> Option<&'static str> {
    match (who, by) {
        // What a reader said of it is no word of its own.
        (Who::Alone, How::Reader) => None,
        (Who::Alone | Who::Holder, _) => {
            Some("is yours: somebody else verifies it, or its command")
        }
        _ => None,
    }
}

const fn against_result(who: Who) -> Option<&'static str> {
    match who {
        Who::Lead | Who::Person => Some("is said to be done, or not to be, by whoever has it"),
        _ => None,
    }
}

fn against_give(to: &str, who: Who) -> Option<&'static str> {
    match who {
        Who::Holder if to != super::LEAD => Some("goes back to who leads you: give it to \"lead\""),
        Who::Harness => Some("is given away by somebody who decides it"),
        _ => None,
    }
}

/// What stands against giving an item up without doing it.
fn against_end(item: &Item, who: Who) -> Option<String> {
    if let Some(words) = item.add.words.as_ref().filter(|_| who != Who::Person) {
        return Some(format!(
            "answers \"{words}\": only words of theirs that say so take it off the list"
        ));
    }
    match who {
        Who::Harness => Some("is taken off the list by somebody who decides it".to_owned()),
        Who::Holder if item.by.is_some() => {
            Some("was given to you: give it to \"lead\", with the reason".to_owned())
        }
        _ => None,
    }
}

impl List {
    /// Whether `change` can be said of `id` by `by`, who is this session itself where nobody is
    /// named.
    pub fn may(
        &self,
        id: &ItemId,
        change: &ListChange,
        by: Option<&Author>,
    ) -> Result<(), Refusal> {
        if let ListChange::Add(add) = change {
            return self.may_add(id, add);
        }
        let item = self.get(id).ok_or_else(|| Refusal::Unknown(id.clone()))?;
        if item.stage.after(change).is_none() {
            return Err(Refusal::Stage {
                item: id.clone(),
                state: item.stage.word(),
                to: change.to(),
            });
        }
        let why = against(item, change, self.who(item, by));
        why.map_or(Ok(()), |why| {
            let item = id.clone();
            Err(Refusal::NotYours { item, why })
        })?;
        if let Some(why) = self.against_product(item, change) {
            let item = id.clone();
            return Err(Refusal::NotYours { item, why });
        }
        match change {
            ListChange::Set(set) => self.may_set(id, set),
            _ => Ok(()),
        }
    }

    /// Product is done only with all that it settles, and what it goes before begins after it.
    fn against_product(&self, item: &Item, change: &ListChange) -> Option<String> {
        match change {
            ListChange::Done { frame, .. } if item.add.kind == Some(Kind::Product) => {
                unsettled(frame.as_deref())
            }
            ListChange::Start | ListChange::Done { .. } => {
                let first = self.waits_for_product(item)?;
                Some(format!(
                    "waits for {}: product settles first what is wanted",
                    first.id
                ))
            }
            _ => None,
        }
    }

    fn may_add(&self, id: &ItemId, add: &Added) -> Result<(), Refusal> {
        if self.get(id).is_some() {
            return Err(Refusal::Taken(id.clone()));
        }
        self.are_known(&add.needs)
    }

    pub(super) fn may_need(&self, id: &ItemId, needs: &[ItemId]) -> Result<(), Refusal> {
        self.are_known(needs)?;
        let way = self.circle(id, needs);
        way.map_or(Ok(()), |way| Err(Refusal::Circle { way }))
    }

    /// Whether each is there. Of another session's items this one hears only what it needs, so
    /// one that is not known yet may still come.
    fn are_known(&self, needs: &[ItemId]) -> Result<(), Refusal> {
        let is_missing = |need: &&ItemId| {
            !(self.index.at.contains_key(need) || self.is_a_childs() && need.parts().is_some())
        };
        match needs.iter().find(is_missing) {
            Some(need) => Err(Refusal::Unknown(need.clone())),
            None => Ok(()),
        }
    }

    /// Whether `by` speaks for everybody who works here: the person, or whoever leads.
    pub(super) fn is_from_above(&self, owner: &Owner, by: Option<&Author>) -> bool {
        match by {
            Some(Author::Owner { .. }) => true,
            Some(Author::Session { session }) => !self.children.contains_key(session),
            Some(Author::Peer(_)) => false,
            Some(Author::Harness) | None => match owner {
                Owner::Here => self.parent.is_none(),
                Owner::Child(_) => false,
                Owner::Team => true,
            },
        }
    }

    fn who(&self, item: &Item, by: Option<&Author>) -> Who {
        let session = match by {
            Some(Author::Owner { .. }) => return Who::Person,
            Some(Author::Harness) => return Who::Harness,
            Some(Author::Session { session }) => Some(session),
            Some(Author::Peer(_)) | None => None,
        };
        match &item.owner {
            Owner::Child(child) if session != Some(child) => Who::Lead,
            Owner::Here if session.is_some() => Who::Lead,
            Owner::Here if !self.is_a_childs() => Who::Alone,
            _ => Who::Holder,
        }
    }
}
