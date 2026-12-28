//! Product goes first. Each new problem has an item that settles what is wanted, and what builds
//! something needs that item: so it is blocked until product is verified, and blocked again when
//! what was settled is found wrong. Nothing here is a state of its own.

use super::{Added, Item, List, ListChange, Owner, Stage};
use crate::model::kinds::Kind;
use crate::session::ids::ItemId;

/// What product settles, each under its own word.
pub const PARTS: [&str; 6] = [
    "Outcome", "Scope", "Success", "Stories", "Journeys", "Approach",
];

/// Where `part` stands as a heading in `text`, which is in small letters: its start and its end.
fn heading(text: &str, part: &str) -> Option<(usize, usize)> {
    let word = format!("{}:", part.to_ascii_lowercase());
    let mut found = text.match_indices(&word);
    found.find_map(|(at, _)| {
        let before = text.get(..at)?.chars().next_back();
        let is_word = before.is_none_or(|before| !before.is_alphanumeric());
        is_word.then_some((at, at + word.len()))
    })
}

/// The parts that `frame` has no words for.
#[must_use]
pub fn missing(frame: &str) -> Vec<&'static str> {
    let text = frame.to_ascii_lowercase();
    let headings = PARTS.map(|part| heading(&text, part));
    let is_said = |(_, end): (usize, usize)| {
        let next = headings.iter().flatten().map(|(at, _)| *at);
        let next = next.filter(|at| *at >= end).min().unwrap_or(text.len());
        text.get(end..next)
            .is_some_and(|words| words.contains(char::is_alphanumeric))
    };
    let parts = PARTS.into_iter().zip(headings);
    let left = parts.filter(|(_, at)| !at.is_some_and(is_said));
    left.map(|(part, _)| part).collect()
}

/// Why `frame` does not settle what is wanted; `None` where it does.
pub(super) fn unsettled(frame: Option<&str>) -> Option<String> {
    let left = missing(frame.unwrap_or_default());
    let left: Vec<String> = left.iter().map(|part| format!("`{part}:`")).collect();
    (!left.is_empty()).then(|| {
        format!(
            "settles what is wanted, and its `evidence` says nothing under {}",
            left.join(", ")
        )
    })
}

impl Added {
    /// Whether product goes before it.
    #[must_use]
    pub fn waits_for_product(&self) -> bool {
        self.kind.is_some_and(Kind::waits_for_product) && !self.is_question()
    }
}

impl List {
    /// The item that settles the problem at hand: one that was put there since a turn last ended with
    /// nothing open. A child works on a problem that was settled before it.
    #[must_use]
    pub fn product(&self) -> Option<&Item> {
        if self.is_a_childs() {
            return None;
        }
        let is_gone = |item: &&Item| matches!(item.stage, Stage::Cancelled | Stage::Given);
        let items = self.items.iter().rev();
        let mut items = items.take_while(|item| item.added > self.marks.settled);
        items.find(|item| item.add.kind == Some(Kind::Product) && !is_gone(item))
    }

    /// What product has settled for the problem at hand, also where that was in another session.
    #[must_use]
    pub fn frame(&self) -> Option<&str> {
        let own = || {
            let open = self.items.iter().filter(|item| item.is_open());
            open.filter(|item| item.owner == Owner::Here)
                .find_map(|item| item.add.frame.as_deref())
        };
        let verified = self
            .product()
            .map(|item| (item.stage == Stage::Verified).then_some(item));
        verified.map_or_else(own, |item| item?.add.frame.as_deref())
    }

    /// Product, while it is not verified and `item` is not to begin before that.
    pub(super) fn waits_for_product(&self, item: &Item) -> Option<&Item> {
        let mut needs = item.add.needs.iter().filter_map(|need| self.now(need));
        needs.find(|need| need.add.kind == Some(Kind::Product) && need.stage != Stage::Verified)
    }

    /// `change` of `item`, or of a new one, with what it needs of product: whoever says it.
    #[must_use]
    pub fn behind_product(&self, item: &ItemId, change: ListChange) -> ListChange {
        let product = self.product();
        let Some(first) = product.filter(|product| product.stage != Stage::Verified) else {
            return change;
        };
        let with = |mut needs: Vec<ItemId>| {
            if !needs.contains(&first.id) {
                needs.push(first.id.clone());
            }
            needs
        };
        match change {
            ListChange::Add(mut add) if add.waits_for_product() => {
                add.needs = with(add.needs);
                ListChange::Add(add)
            }
            ListChange::Set(mut set) if self.needs_product(item) => {
                set.needs = set.needs.map(with);
                ListChange::Set(set)
            }
            other => other,
        }
    }

    fn needs_product(&self, item: &ItemId) -> bool {
        self.get(item)
            .is_some_and(|item| item.add.waits_for_product())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_part_has_words_of_its_own() {
        let whole = "Outcome: dates sort. Scope: the list, not the export. Success: the check in \
                     tests/a. Stories: a reader sees the newest first. Journeys: opens it, sees it; \
                     no dates, no change. Approach: sort when it is read.";
        assert_eq!(missing(whole), [""; 0]);
        assert_eq!(missing(&whole.to_uppercase()), [""; 0]);
        // A heading without words says nothing, and a word that only ends like one is none.
        let left = missing("Outcome: Scope: the list. Unsuccess: x");
        assert_eq!(
            left,
            ["Outcome", "Success", "Stories", "Journeys", "Approach"]
        );
        assert_eq!(missing(""), PARTS);
    }
}
