//! What the last words of a turn say of the list: they answer questions, and tell how far the rest is.

use super::super::Loop;
use super::{own_of, written};
use crate::native::boot::skills::first_sentence;
use crate::native::opinion::Work;
use crate::native::tools::list::evidence::answered;
use crate::native::wake::now_ms;
use crate::session::event::Author;
use crate::session::ids::ItemId;
use crate::session::journal::Proof;
use crate::session::list::{Changed, How, ListChange, State, short};
use crate::session::log::LogError;

/// As much of the last message as may hold its first sentence, in bytes.
const SENTENCE: usize = 400;

impl Loop {
    /// The last reply answers what was asked: such items need no word of the model.
    pub(in crate::native::turn) async fn answers(&self) -> Result<(), LogError> {
        let asked: Vec<ItemId> = self.journal.list(|list| {
            let now = list.at(now_ms());
            let open = own_of(list);
            let open = open.filter(|item| item.is_open() && item.add.is_question());
            // What it needs is not there yet, so no reply can have answered it.
            let open = open.filter(|item| !matches!(now.state(item), State::Blocked(_)));
            open.map(|item| item.id.clone()).collect()
        });
        for id in asked {
            let of = id.clone();
            let look = move |work: &Work<'_>| answered(work, &of).ok();
            let seen = self.cx.blocking(move |cx| cx.past.judge(cx, look)).await;
            let Some((evidence, level)) = seen.flatten() else {
                continue;
            };
            let proof = Proof {
                done: ListChange::done(evidence, level),
                by: Some(How::Answer),
                shown: "answered".to_owned(),
            };
            written(self.journal.prove(&id, proof))?;
        }
        Ok(())
    }

    /// The turn ends with something begun and not finished. Where the model has not said how far it
    /// is, its last words say so, for whoever leads and whoever goes on with it.
    pub(in crate::native::turn) fn says_how_far(&self, words: &str) -> Result<(), LogError> {
        let status = short(&first_sentence(words, SENTENCE));
        let going = self.journal.list(|list| {
            let item = list.unsaid()?;
            let is_new = item.status.as_ref().is_none_or(|last| last.text != status);
            is_new.then(|| item.id.clone())
        });
        let Some(item) = going.filter(|_| !status.is_empty()) else {
            return Ok(());
        };
        let set = Changed {
            status: Some(status),
            ..Changed::default()
        };
        let by = Some(Author::Harness);
        written(self.journal.say_of(&item, ListChange::Set(set), by))
    }
}
