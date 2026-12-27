//! The latest status of an item: a few words by whoever works on it, on what is done and what is
//! next. Its lead and the person read it at any time, and whoever takes the item over starts from
//! it.

use serde::{Deserialize, Serialize};

use super::{Changed, How, Item, List, ListChange, Moment, Owner, Stage, State};
use crate::session::event::{Event, Listed};

/// A status is one line of so many letters.
const LETTERS: usize = 120;
/// After so much work without a new one nobody can tell from it any more how far the item is.
const STALE_MS: u64 = 10 * 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub text: String,
    pub at_ms: u64,
    /// The event that said it.
    pub seq: u64,
    /// Whoever has the item said it; otherwise it was taken from their last message.
    pub is_own: bool,
    /// What had gone into the item by then.
    spent_ms: u64,
}

/// `text` as a status is kept.
#[must_use]
pub fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LETTERS) {
        Some((end, _)) => format!("{}…", line.get(..end).unwrap_or_default().trim_end()),
        None => line,
    }
}

impl Item {
    pub(super) fn take_status(&mut self, event: &Event, listed: &Listed, total_ms: u64) {
        if let ListChange::Set(Changed {
            status: Some(text), ..
        }) = &listed.change
        {
            self.status = Some(Status {
                text: text.clone(),
                at_ms: event.at_ms,
                seq: event.seq,
                is_own: listed.by.is_none(),
                spent_ms: self.spent.at(total_ms),
            });
        }
    }

    /// What was said last of how far it is.
    #[must_use]
    pub fn latest(&self) -> Option<String> {
        self.status.as_ref().map(|status| status.text.clone())
    }

    /// Whether its status is about the attempt that runs, or was last.
    #[must_use]
    pub fn says_how_far(&self) -> bool {
        let status = self.status.as_ref();
        self.tries == 0 || status.is_some_and(|status| status.seq > self.begun)
    }

    /// How it was left by whoever had it, for whoever goes on with it.
    #[must_use]
    pub fn left_off(&self) -> Option<String> {
        let said = self.status.as_ref();
        let said = said.map(|status| format!("last status: {}", status.text));
        let how = match &self.failure {
            Some(why) => Some(why.say()),
            None => (self.tries > 0).then(|| "not finished".to_owned()),
        };
        let all: Vec<String> = how.into_iter().chain(said).collect();
        (!all.is_empty()).then(|| all.join("; "))
    }
}

impl List {
    /// Whether a command has shown everything that this session did since its last turn ended.
    #[must_use]
    pub fn is_proven(&self) -> bool {
        let here = self.items.iter().filter(|item| item.owner == Owner::Here);
        let mut now = here.filter(|item| item.moved > self.ended()).peekable();
        let is_run = |item: &Item| {
            item.stage == Stage::Verified && matches!(item.seen, Some((How::Run(_), _)))
        };
        now.peek().is_some() && now.all(is_run)
    }

    /// What this session has begun and has not said the status of since its last turn ended.
    #[must_use]
    pub fn unsaid(&self) -> Option<&Item> {
        let is_said = |item: &Item| {
            let status = item.status.as_ref();
            status.is_some_and(|status| status.is_own && status.seq > self.ended())
        };
        let mut own = self.items.iter().filter(|item| item.owner == Owner::Here);
        own.find(|item| item.stage == Stage::Going && !is_said(item))
    }
}

impl Moment<'_> {
    /// `2 min ago: two of four tests pass`, for as long as it is of use.
    pub(super) fn latest(&self, item: &Item, state: &State) -> Option<String> {
        let is_over = matches!(
            state,
            State::Is(Stage::Complete | Stage::Verified | Stage::Cancelled | Stage::Given)
        );
        let status = item.status.as_ref().filter(|_| !is_over)?;
        let ago = self.now_ms.saturating_sub(status.at_ms) / 60_000;
        Some(match ago {
            0 => format!("just now: {}", status.text),
            ago => format!("{ago} min ago: {}", status.text),
        })
    }

    /// The minutes of work that went into `item` since its last status, where those are too many.
    #[must_use]
    pub fn unsaid_min(&self, item: &Item) -> Option<u64> {
        let status = item.status.as_ref().filter(|_| item.says_how_far());
        let since = status.map_or(item.before_ms, |status| status.spent_ms);
        let ms = self.spent_ms(item).saturating_sub(since);
        // In whole steps: it is asked for once in each.
        (ms >= STALE_MS).then_some(ms / STALE_MS * (STALE_MS / 60_000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_one_short_line() {
        assert_eq!(short(" two of\n four  pass "), "two of four pass");
        let long = short(&"ä".repeat(LETTERS + 1));
        assert_eq!(long.chars().count(), LETTERS + 1);
        assert!(long.ends_with('…'));
    }
}
