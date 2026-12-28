//! What a child was given and no command shows: its last words complete that.

use super::super::Loop;
use super::{Track, check_of, own_of, written};
use crate::model::kinds::Kind;
use crate::native::wake::now_ms;
use crate::session::event::{Author, Level};
use crate::session::ids::{CallId, ItemId};
use crate::session::journal::Proof;
use crate::session::list::{Item, ListChange, Stage, missing};
use crate::session::log::LogError;

/// What whoever leads has given, and what no command shows: its owner's answer completes it.
fn is_for_an_answer(item: &Item) -> bool {
    matches!(item.by, Some(Author::Session { .. })) && check_of(item).is_none()
}

/// Whether it settles what is wanted: only words that name all of that complete it.
fn settles(item: &Item) -> bool {
    item.add.kind == Some(Kind::Product)
}

impl Loop {
    /// The model wants to end its turn: what it was given and no command shows is answered by what
    /// it says, one item each time.
    pub(in crate::native::turn) fn speaks_for(&self, words: &str, track: &mut Track) {
        let is_whole = missing(words).is_empty();
        let answered = &track.answered;
        let next: Vec<ItemId> = self.journal.list(|list| {
            let queue = list.at(now_ms()).queue().into_iter();
            let mut queue = queue.filter(|item| !answered.contains(&item.id));
            let next = queue.next().map(|item| &item.id);
            let own = own_of(list).filter(|item| is_for_an_answer(item));
            let own = own.filter(|item| is_whole || !settles(item));
            let own = own.filter(|item| item.stage == Stage::Going || Some(&item.id) == next);
            own.map(|item| item.id.clone()).collect()
        });
        track.answered.extend(next);
    }

    /// A child's answer completes that; whoever leads looks at it and verifies it.
    pub(in crate::native::turn) fn is_answered(
        &self,
        words: &str,
        track: &Track,
    ) -> Result<(), LogError> {
        let is_product = |id: &ItemId| self.journal.list(|list| list.get(id).is_some_and(settles));
        for id in &track.answered {
            let proof = Proof {
                done: ListChange::Done {
                    evidence: CallId("answer".to_owned()),
                    level: Level::Observed,
                    frame: is_product(id).then(|| words.into()),
                },
                by: None,
                shown: String::new(),
            };
            written(self.journal.prove(id, proof))?;
        }
        Ok(())
    }
}
