//! What a child has to know of the items of others: those that its own wait for, whatever is so
//! urgent that everybody stops, and that somebody else goes on with one of its own.

use std::collections::BTreeMap;

use futures_util::{StreamExt as _, TryStreamExt as _, stream};

use super::super::{letter, order};
use super::Keeper;
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{Added, Changed, How, Item, List, ListChange, Owner, Rank, Stage, down};
use crate::session::log::LogError;
use crate::session::order::What;

/// How an item of somebody else stands for a child that waits for it: how urgent it is, and
/// whether it is over.
pub(super) type Known = (Rank, Option<ListChange>);

/// What one child is to be told of an item.
struct News {
    child: SessionId,
    /// As it is called here.
    item: ItemId,
    text: String,
    now: Known,
}

impl Keeper {
    /// The second half of giving an item away: whoever had it is told that another goes on.
    pub(super) async fn has_heirs(&mut self) -> Result<(), LogError> {
        let given: Vec<(Item, String)> = self.cx.journal.list(|list| {
            let open = list.items().iter();
            let open = open.filter(|item| item.is_open() && item.stage != Stage::Complete);
            open.filter_map(|item| {
                let heir = list.heir(&item.id)?;
                Some((item.clone(), list.name_of(&heir.owner).to_owned()))
            })
            .collect()
        });
        for (item, to) in given {
            let give = ListChange::Give { to };
            match &item.owner {
                Owner::Here => self.say(&item.id, give, None)?,
                Owner::Child(child) => {
                    let key = (child.clone(), item.id.clone());
                    let now = (item.add.rank, Some(give.clone()));
                    if self.told.get(&key) != Some(&now)
                        && self.sent(child, Some(&item.id), give).await
                    {
                        self.told.insert(key, now);
                    }
                }
                Owner::Team => {}
            }
        }
        Ok(())
    }

    async fn sent(&mut self, child: &SessionId, item: Option<&ItemId>, change: ListChange) -> bool {
        let sent = order(&self.cx, child, item, change, None).await;
        self.is_behind |= sent.is_err();
        sent.inspect_err(|why| untold(child, why)).is_ok()
    }

    /// Tell each child at work what it waits for: the items of others that its own need, and
    /// whatever is so urgent that everybody stops.
    pub(super) async fn forward(&mut self) {
        self.is_behind = false;
        let news = self.cx.journal.list(|list| self.news(list));
        for one in news {
            if self.tell(&one).await {
                self.told.insert((one.child, one.item), one.now);
            } else {
                self.is_behind = true;
            }
        }
    }

    fn news(&self, list: &List) -> Vec<News> {
        let at_work = list.children().iter().filter(|(_, child)| child.at_work);
        let mut news = Vec::new();
        for (child, _) in at_work {
            for (id, now) in concerns(list, child, &self.told) {
                let was = self.told.get(&(child.clone(), id.clone()));
                if was != Some(&now) {
                    let text = list.get(&id).map(|item| item.text().to_owned());
                    news.push(News {
                        child: child.clone(),
                        item: id,
                        text: text.unwrap_or_default(),
                        now,
                    });
                }
            }
        }
        news
    }

    /// Everything that a child has to know of one item. It has no effect where it knows it.
    async fn tell(&self, one: &News) -> bool {
        let name = letter(&one.child, &self.cx);
        let item = down(&name, &one.item);
        let heard = Some(self.cx.journal.list(List::seq));
        let me = &self.cx.journal.opened().id;
        let orders = changes(one).map(|change| What::List {
            item: Some(item.clone()),
            change: Box::new(change),
            of: None,
            heard,
        });
        let orders = stream::iter(orders).map(Ok);
        let sent = orders.try_for_each(async |what| {
            let team = &self.cx.team;
            team.order(me, &one.child, &what).await
        });
        let sent = sent.await;
        sent.inspect_err(|why| untold(&one.child, why)).is_ok()
    }
}

fn untold(child: &SessionId, why: &str) {
    tracing::warn!(%child, why, "a child was not told of an item");
}

/// An item of somebody else as a child's list has it.
fn changes(one: &News) -> [ListChange; 3] {
    let (rank, over) = &one.now;
    let added = Added {
        rank: *rank,
        ..Added::new(one.text.clone())
    };
    let set = Changed {
        rank: Some(*rank),
        ..Changed::default()
    };
    // Open again, or still: the child may have heard that it was over.
    let open = || ListChange::Verify {
        ok: false,
        by: How::Look,
        shown: "it is open".to_owned(),
    };
    let stands = over.clone().unwrap_or_else(open);
    [ListChange::Add(added), ListChange::Set(set), stands]
}

/// The items of others that matter to `child` now, or did when it was told of them.
fn concerns(
    list: &List,
    child: &SessionId,
    told: &BTreeMap<(SessionId, ItemId), Known>,
) -> BTreeMap<ItemId, Known> {
    let its = Owner::Child(child.clone());
    let mut ids: Vec<&ItemId> = Vec::new();
    for item in list.items().iter().filter(|item| item.is_open()) {
        if item.owner == its {
            ids.extend(&item.add.needs);
        } else if item.add.rank == Rank::URGENT {
            ids.push(&item.id);
        }
    }
    let before = told.keys().filter(|(of, _)| of == child);
    ids.extend(before.map(|(_, item)| item));
    let known = ids.into_iter().filter_map(|id| {
        let item = list.get(id).filter(|item| item.owner != its)?;
        // Whoever goes on with it stands for it.
        let now = list.now(id)?;
        let is_urgent = now.is_urgent_for_all();
        let rank = if is_urgent {
            Rank::URGENT
        } else {
            Rank::default()
        };
        Some((item.id.clone(), (rank, over(now))))
    });
    known.collect()
}

/// What to say of an item that is not open any more.
fn over(item: &Item) -> Option<ListChange> {
    match item.stage {
        Stage::Verified => {
            let (by, shown) = item.seen.clone()?;
            Some(ListChange::Verify {
                ok: true,
                by,
                shown,
            })
        }
        Stage::Cancelled => Some(ListChange::Cancel {
            why: item.end.clone().unwrap_or_default(),
        }),
        _ => None,
    }
}
