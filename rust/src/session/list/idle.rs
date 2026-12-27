//! Which item of a child that shows no sign of life is to be named to its lead.

use super::{Item, Moment, Notice, Owner, Stage, State, Why};
use crate::session::ids::ItemId;

impl<'a> Moment<'a> {
    /// The item that `owner` is at, or could begin and has not; else the first that waits for what
    /// nobody works at. `None` where one was named before, or where the wait ends by itself.
    #[must_use]
    pub fn idles_at(&self, owner: &Owner) -> Option<&'a Item> {
        let its = self.list.items.iter().filter(|item| item.owner == *owner);
        let is_named = |item: &Item| matches!(item.notice, Some(Notice::Idle { .. }));
        if its.clone().any(is_named) {
            return None;
        }
        let of = |stage: Stage| its.clone().filter(move |item| item.stage == stage);
        let begun_first = || of(Stage::Going).chain(of(Stage::New));
        let ready = begun_first().find(|item| self.state(item).is_ready());
        let stands = |item: &&Item| !self.goes_on(item, self.list.items.len());
        let item = ready.or_else(|| begun_first().find(stands))?;
        item.notice.is_none().then_some(item)
    }

    /// Whether what stops `item` goes away without a decision of the lead. `left` bounds the way
    /// through items that need each other.
    fn goes_on(&self, item: &Item, left: usize) -> bool {
        let has_end = item.hold.as_ref().is_some_and(|it| it.until_ms.is_some());
        let mut why = self.stopped_by(item).into_iter();
        why.all(|why| match why {
            Why::Needs(id) | Why::Urgent(id) => left > 0 && self.is_coming(&id, left - 1),
            // It stands on the deck until the person answers.
            Why::Asked(_) => true,
            Why::Held(_) => has_end,
        })
    }

    /// Whether somebody works at `id`, or gets to it.
    fn is_coming(&self, id: &ItemId, left: usize) -> bool {
        let at = self.list.now_of(id);
        // One that is not known here yet is told by whoever has it.
        let Some(item) = at.and_then(|at| self.list.items.get(at)) else {
            return true;
        };
        match self.state(item) {
            State::Is(Stage::Errored | Stage::Cancelled | Stage::Given)
            | State::Idle(_)
            | State::Orphaned => false,
            _ => self.goes_on(item, left),
        }
    }
}
