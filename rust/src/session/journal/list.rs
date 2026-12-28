//! The list, as it is changed: whether a change is allowed is asked and answered under the same
//! lock that it is written under.

use super::{Inner, Journal, Taken, unwritten};
use crate::session::event::{Author, Body, Listed};
use crate::session::ids::ItemId;
use crate::session::list::{
    Added, Failure, How, Item, List, ListChange, Owner, Refusal, Stage, saved, up,
};
use crate::session::log::LogError;
use crate::session::order::{Refused, What};

/// Why a change of the list is not in the log.
#[derive(Debug, thiserror::Error)]
pub enum Unlisted {
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error(transparent)]
    Log(#[from] LogError),
}

/// What shows that an item is done.
#[derive(Debug, Clone)]
pub struct Proof {
    pub done: ListChange,
    /// How it is verified by that at once; `None` where somebody else has to look.
    pub by: Option<How>,
    pub shown: String,
}

impl Journal {
    /// Look at the list as it is now.
    pub fn list<T>(&self, look: impl FnOnce(&List) -> T) -> T {
        look(self.lock().glance.list())
    }

    /// The list as it is kept beside the log, and its last change.
    pub fn saved(&self) -> serde_json::Result<(Vec<u8>, u64)> {
        let inner = self.lock();
        let bytes = saved::bytes(&inner.glance, inner.log.last())?;
        Ok((bytes, inner.glance.list().seq()))
    }

    /// Put an item on this session's own list.
    pub fn put(&self, added: Added, by: Option<Author>) -> Result<ItemId, Unlisted> {
        self.change(None, ListChange::Add(added), by)
    }

    /// Say `change` of `item`; `by`: whose word it is, where it is not the session's own.
    pub fn say_of(
        &self,
        item: &ItemId,
        change: ListChange,
        by: Option<Author>,
    ) -> Result<(), Unlisted> {
        self.change(Some(item), change, by).map(|_| ())
    }

    /// An item of this session's own is done, and by `proof` verified as well, whether anybody has
    /// said that it was begun or not.
    pub fn prove(&self, item: &ItemId, proof: Proof) -> Result<(), Unlisted> {
        let by = || Some(Author::Harness);
        let stage = self.list(|list| list.get(item).map(|item| item.stage));
        if matches!(stage, Some(Stage::New | Stage::Errored)) {
            self.say_of(item, ListChange::Start, by())?;
        }
        if stage != Some(Stage::Complete) {
            self.say_of(item, proof.done, by())?;
        }
        let Some(how) = proof.by else {
            return Ok(());
        };
        let verified = ListChange::Verify {
            ok: true,
            by: how,
            shown: proof.shown,
        };
        self.say_of(item, verified, by())
    }

    /// The item that this session has begun and is not done with will not be: `why`.
    pub fn fail(&self, why: Failure) -> Result<(), Unlisted> {
        let going = self.list(|list| {
            let mut items = list.items().iter();
            let going = items.find(|i| i.owner == Owner::Here && i.stage == Stage::Going);
            going.map(|item| item.id.clone())
        });
        let Some(item) = going else {
            return Ok(());
        };
        self.say_of(&item, ListChange::Fail { why }, Some(Author::Harness))
    }

    fn change(
        &self,
        item: Option<&ItemId>,
        change: ListChange,
        by: Option<Author>,
    ) -> Result<ItemId, Unlisted> {
        let mut inner = self.lock();
        let (item, seq) = inner.change(item, change, by)?;
        drop(inner);
        self.grew.send_replace(seq);
        Ok(item)
    }
}

impl Inner {
    fn change(
        &mut self,
        item: Option<&ItemId>,
        change: ListChange,
        by: Option<Author>,
    ) -> Result<(ItemId, u64), Unlisted> {
        let list = self.glance.list();
        let item = item.cloned().unwrap_or_else(|| list.next_id());
        let change = list.behind_product(&item, change);
        list.may(&item, &change, by.as_ref())?;
        let listed = Listed {
            item: item.clone(),
            change,
            by,
            heard: None,
        };
        let event = self.append(Body::Listed(listed), None)?;
        Ok((item, event.seq))
    }

    /// What `by` orders or tells of the list; the event's number where there is one.
    pub(super) fn take_list(&mut self, what: &What, by: &Author) -> Result<Option<u64>, Refused> {
        let What::List {
            item,
            change,
            of,
            heard,
        } = what
        else {
            return Ok(None);
        };
        let whose = of.clone().unwrap_or_else(|| by.clone());
        match (*heard, item) {
            (Some(heard), Some(item)) => self.is_told(item, change, by, (whose, heard)),
            (Some(_), None) => Err(Refused::Invalid("what is told has a name".to_owned())),
            (None, None) if self.has_put(change, by) => Ok(None),
            (None, item) => self.is_ordered(item.as_ref(), change, whose),
        }
    }

    /// Whoever leads changes something; `whose` word that is may be another's which it passes on.
    fn is_ordered(
        &mut self,
        item: Option<&ItemId>,
        change: &ListChange,
        whose: Author,
    ) -> Result<Option<u64>, Refused> {
        match self.change(item, change.clone(), Some(whose)) {
            Ok((_, seq)) => Ok(Some(seq)),
            Err(Unlisted::Refused(why)) => Err(Refused::Invalid(why.to_string())),
            Err(Unlisted::Log(error)) => Err(unwritten(error)),
        }
    }

    /// Another session says what happened on its own list, in event `heard` of its log.
    fn is_told(
        &mut self,
        item: &ItemId,
        change: &ListChange,
        by: &Author,
        (whose, heard): (Author, u64),
    ) -> Result<Option<u64>, Refused> {
        let list = self.glance.list();
        let child = match by {
            Author::Session { session } => list.children().get(session),
            _ => None,
        };
        let is_known = match child {
            Some(child) => heard <= list.heard(&child.name),
            // Of the lead's log only what concerns this session is told, and again after a restart.
            None => list.get(item).is_some_and(|item| is_so(item, change)),
        };
        if is_known {
            return Ok(None);
        }
        let name = child.map(|child| child.name.clone());
        let named = |id: &ItemId| match &name {
            Some(name) => up(name, id),
            None => id.clone(),
        };
        let listed = Listed {
            item: named(item),
            change: change.clone().renamed(named),
            by: Some(whose),
            heard: Some(heard),
        };
        let event = self.append(Body::Listed(listed), None).map_err(unwritten)?;
        Ok(Some(event.seq))
    }

    /// Whether the same was put on the list by `by` and is open: an order that came twice.
    fn has_put(&self, change: &ListChange, by: &Author) -> bool {
        let ListChange::Add(added) = change else {
            return false;
        };
        let mut items = self.glance.list().items().iter();
        items.any(|item| item.is_open() && item.by.as_ref() == Some(by) && item.add == *added)
    }
}

/// Whether `item` is already as `change` tells.
fn is_so(item: &Item, change: &ListChange) -> bool {
    match change {
        ListChange::Add(_) => true,
        ListChange::Set(set) => set.rank == Some(item.add.rank),
        change => change.brings() == Some(item.stage),
    }
}

/// An order of the list has its event, or had it before.
pub(super) const fn taken(seq: Option<u64>) -> Taken {
    match seq {
        Some(_) => Taken::New,
        None => Taken::Again,
    }
}
