//! What the list asks of its session: its own work, and of its children's what only it can decide.

use super::{Added, How, Item, Moment, Owner, Rank, Stage, State, Why};
use crate::session::ids::ItemId;

impl<'a> Moment<'a> {
    /// The items of others, and the own ones that cannot go on, about which this session has to
    /// decide something, each with how it stands.
    #[must_use]
    pub fn to_decide(&self) -> Vec<(&'a Item, State)> {
        let all = self.in_order().into_iter();
        let stuck: Vec<_> = self.stuck().into_iter().map(|item| &item.id).collect();
        all.filter(|(item, state)| match &item.owner {
            Owner::Team => false,
            // Whoever leads a child is told of all that it cannot do.
            Owner::Here if self.list.is_a_childs() => false,
            Owner::Here => match state {
                State::Is(Stage::Complete) => item.add.check() == Some(&How::Reader),
                State::Is(Stage::Errored) => true,
                _ => stuck.contains(&&item.id),
            },
            Owner::Child(_) => match state {
                State::Is(Stage::Complete) => is_for_the_lead(item),
                State::Is(Stage::Errored) | State::Orphaned | State::TimedOut | State::Idle(_) => {
                    true
                }
                // A child has made it urgent for itself: does it hold for all?
                _ => {
                    stuck.contains(&&item.id)
                        || (item.is_open() && item.add.rank == Rank::URGENT && !item.is_for_all)
                }
            },
        })
        .collect()
    }

    /// What is open, under its own names and with the time that was spent on it, for a session that
    /// goes on with this one. A child's goes along as its own: the child stays behind.
    #[must_use]
    pub fn still_open(&self) -> Vec<(ItemId, Added)> {
        let all = self.in_order().into_iter().map(|(item, _)| item);
        let open: Vec<_> = all
            .filter(|item| item.is_open() && item.owner != Owner::Team)
            .collect();
        let goes = |id: &ItemId| open.iter().any(|item| item.id == *id);
        let add = open.iter().map(|item| {
            let mut added = Added {
                question: false,
                check: item.add.check().cloned(),
                from: None,
                spent_ms: self.spent_ms(item),
                frame: item
                    .add
                    .frame
                    .clone()
                    .or_else(|| self.list.frame().map(Into::into)),
                ..item.add.clone()
            };
            added.needs.retain(goes);
            added.tried.extend(item.left_off());
            added.found = added.found.filter(goes);
            (item.id.clone(), added)
        });
        add.collect()
    }

    /// Whether what stops the open items of this session goes away without it: another's work, or a
    /// time that comes.
    #[must_use]
    pub fn waits(&self) -> bool {
        let is_coming = |why: &Why| match why {
            Why::Needs(need) => self
                .list
                .get(need)
                .is_some_and(|need| need.owner != Owner::Here && need.stage != Stage::Cancelled),
            Why::Urgent(id) => self
                .list
                .get(id)
                .is_some_and(|one| one.owner != Owner::Here),
            Why::Held(_) | Why::Asked(_) => false,
        };
        let open = self.list.items.iter();
        let mut open = open.filter(|item| item.is_open() && item.owner == Owner::Here);
        open.any(|item| match self.state(item) {
            State::Blocked(why) => {
                let until = item.hold.as_ref().map(|hold| hold.until_ms.is_some());
                why.iter().all(|why| match why {
                    Why::Held(_) => until == Some(true),
                    why => is_coming(why),
                })
            }
            _ => false,
        })
    }
}

/// Whether nobody else finds out if a child's item is done.
fn is_for_the_lead(item: &Item) -> bool {
    matches!(item.add.check(), Some(How::Look | How::Reader) | None)
}
