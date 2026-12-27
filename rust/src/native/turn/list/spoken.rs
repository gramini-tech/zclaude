//! What the last words of a turn say of the list: they answer questions, complete what no command
//! shows, and tell how far the rest is.

use super::super::Loop;
use super::{Track, check_of, own_of, written};
use crate::native::boot::skills::first_sentence;
use crate::native::opinion::Work;
use crate::native::tools::list::evidence::answered;
use crate::native::wake::now_ms;
use crate::session::event::{Author, Level};
use crate::session::ids::{CallId, ItemId};
use crate::session::journal::Proof;
use crate::session::list::{Changed, How, Item, ListChange, Stage, State, short};
use crate::session::log::LogError;

/// As much of the last message as may hold its first sentence, in bytes.
const SENTENCE: usize = 400;

/// What whoever leads has given, and what no command shows: its owner's answer completes it.
fn is_for_an_answer(item: &Item) -> bool {
    matches!(item.by, Some(Author::Session { .. })) && check_of(item).is_none()
}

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
                done: ListChange::Done { evidence, level },
                by: Some(How::Answer),
                shown: "answered".to_owned(),
            };
            written(self.journal.prove(&id, proof))?;
        }
        Ok(())
    }

    /// The model wants to end its turn: what it was given and no command shows is answered by what
    /// it says, one item each time.
    pub(in crate::native::turn) fn speaks_for(&self, track: &mut Track) {
        let answered = &track.answered;
        let next: Vec<ItemId> = self.journal.list(|list| {
            let queue = list.at(now_ms()).queue().into_iter();
            let mut queue = queue.filter(|item| !answered.contains(&item.id));
            let next = queue.next().map(|item| &item.id);
            let own = own_of(list).filter(|item| is_for_an_answer(item));
            let own = own.filter(|item| item.stage == Stage::Going || Some(&item.id) == next);
            own.map(|item| item.id.clone()).collect()
        });
        track.answered.extend(next);
    }

    /// A child's answer completes that; whoever leads looks at it and verifies it.
    pub(in crate::native::turn) fn is_answered(&self, track: &Track) -> Result<(), LogError> {
        for id in &track.answered {
            let proof = Proof {
                done: ListChange::Done {
                    evidence: CallId("answer".to_owned()),
                    level: Level::Observed,
                },
                by: None,
                shown: String::new(),
            };
            written(self.journal.prove(id, proof))?;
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
