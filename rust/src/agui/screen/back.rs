//! Going back, as far as a screen holds the session: what still counts, which words of the person
//! can be gone back to, and what that would do to files.

use std::collections::BTreeMap;

use serde::Deserialize as _;

use super::{Screen, ours, seq_of};
use crate::agui::event::{Message, Role};
use crate::session::block::Block;
use crate::session::event::Touched;

/// A file that a rewind would put back, with the lines that it was changed by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Back {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

/// The events that no longer count, as `undone` of the state has them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stretches(Vec<(u64, u64)>);

impl Stretches {
    #[must_use]
    pub fn hold(&self, message: &Message) -> bool {
        let is_in = |seq| self.0.iter().any(|(from, to)| (*from..=*to).contains(&seq));
        seq_of(message).is_some_and(is_in)
    }
}

impl Screen {
    #[must_use]
    pub fn undone(&self) -> Stretches {
        let undone = self.state().get("undone").cloned().unwrap_or_default();
        Stretches(serde_json::from_value(undone).unwrap_or_default())
    }

    fn live(&self) -> impl Iterator<Item = &Message> {
        let undone = self.undone();
        self.messages()
            .iter()
            .filter(move |message| !undone.hold(message))
    }

    /// What the person said and still counts, each with its event.
    #[must_use]
    pub fn prompts(&self) -> Vec<(u64, String)> {
        let said = self.live().filter(|message| is_owner(message));
        said.filter_map(|message| Some((seq_of(message)?, message.words())))
            .collect()
    }

    /// What going back to just before event `to` would put back.
    #[must_use]
    pub fn back_to(&self, to: u64) -> Vec<Back> {
        let mut files: BTreeMap<String, Back> = BTreeMap::new();
        let since = |message: &&Message| seq_of(message).is_some_and(|seq| seq >= to);
        for message in self.live().filter(since) {
            let (touched, shown) = changes(message);
            for one in touched {
                files.entry(one.path.clone()).or_insert_with(|| Back {
                    path: one.path,
                    added: 0,
                    removed: 0,
                });
            }
            for block in &shown {
                count(&mut files, block);
            }
        }
        files.into_values().collect()
    }
}

/// Whether the person at a screen said it.
#[must_use]
pub fn is_owner(message: &Message) -> bool {
    message.role == Role::User && message.name.is_none()
}

/// The files that a call or a rewind touched, and what it showed.
fn changes(message: &Message) -> (Vec<Touched>, Vec<Block>) {
    let marks = ours(message.metadata.as_ref());
    let touched = message.field("touched").or_else(|| marks?.get("touched"));
    let touched = touched.and_then(|touched| Vec::deserialize(touched).ok());
    (touched.unwrap_or_default(), blocks_of(message))
}

/// What a call showed or a message holds, where that is more than its words.
#[must_use]
pub fn blocks_of(message: &Message) -> Vec<Block> {
    let blocks = ours(message.metadata.as_ref()).and_then(|marks| marks.get("blocks"));
    let blocks = blocks.and_then(|blocks| Vec::deserialize(blocks).ok());
    blocks.unwrap_or_default()
}

fn count(files: &mut BTreeMap<String, Back>, block: &Block) {
    if let Block::Diff {
        file,
        added,
        removed,
        ..
    } = block
        && let Some(back) = files.get_mut(file.say().as_str())
    {
        back.added += added;
        back.removed += removed;
    }
}
