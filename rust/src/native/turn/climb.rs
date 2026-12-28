//! What follows when what was made is found wanting: the item is begun anew. A child does that in a
//! window of its own, with instructions that doubt how the request was read, and thinks harder; then a
//! stronger model takes over. Whoever is led by nobody keeps its conversation and the effort it has.

use serde_json::json;

use super::Loop;
use super::list::own_of;
use crate::model::effort::Effort;
use crate::model::tiers::Tier;
use crate::native::facts;
use crate::session::event::Body;
use crate::session::list::{Changed, Failure, Item, Stage};
use crate::session::log::LogError;
use crate::session::options::TIER;

/// So often an item is attempted where no stronger model may take over: most of what trying again
/// mends is mended by then.
const MOST: u32 = 3;

/// Who goes on after an attempt that has failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// Nobody is left to try.
    Rest,
    Again,
    /// A stronger model.
    Up(Tier),
}

/// After the so-manieth attempt; `up` is the next stronger model, if there may be one.
const fn after(attempt: u32, up: Option<Tier>) -> Then {
    match up {
        Some(tier) if attempt > 1 => Then::Up(tier),
        None if attempt >= MOST => Then::Rest,
        _ => Then::Again,
    }
}

/// What came of beginning anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Next {
    Begun,
    /// Nobody is left to try.
    Nobody,
}

/// What is wrong with what was made.
pub(super) struct Found<'a> {
    pub item: &'a Item,
    /// In a sentence, after "and".
    pub what: String,
    /// What the check printed.
    pub printed: &'a str,
}

impl<'a> Found<'a> {
    /// What whoever looked at it wrote.
    fn seen(item: &'a Item) -> Self {
        let seen = item.seen.as_ref().map(|(_, shown)| shown.trim());
        let seen = seen.unwrap_or_default().trim_end_matches('.');
        Self {
            item,
            what: format!("whoever looked at it found: {seen}."),
            printed: "",
        }
    }

    fn for_good(&self) -> Failure {
        let attempts = self.item.attempt;
        Failure::Cannot(format!("after {attempts} attempts, {}", self.what))
    }

    /// What whoever begins anew is told.
    fn again(&self, attempt: u32) -> String {
        include_str!("../../../assets/prompt/again.md")
            .trim_end()
            .replace("{attempt}", &attempt.to_string())
            .replace("{item}", self.item.id.as_str())
            .replace("{found}", &self.what)
    }
}

impl Loop {
    /// The next stronger tier that this child may go on at.
    async fn next_up(&self) -> Result<Option<Tier>, LogError> {
        let up_to = self.up_to().await?;
        let most = up_to.as_deref().and_then(Tier::parse);
        let now = self.chosen.tier.as_deref().and_then(Tier::parse);
        let next = now.and_then(Tier::above);
        Ok(next.filter(|next| most.is_some_and(|most| *next >= most)))
    }

    /// Begin the item anew.
    pub(super) async fn begins_anew(&mut self, found: &Found<'_>) -> Result<Next, LogError> {
        let now = self.effort_for(found.item);
        match after(found.item.attempt, self.next_up().await?) {
            Then::Rest => return Ok(Next::Nobody),
            Then::Again => self.tries_anew(found, now.more()).await?,
            Then::Up(tier) => {
                self.goes_up(tier)?;
                self.tries_anew(found, now).await?;
            }
        }
        Ok(Next::Begun)
    }

    fn goes_up(&self, tier: Tier) -> Result<(), LogError> {
        tracing::info!(%tier, "it was found wanting again; a stronger model goes on");
        let values = [(TIER.to_owned(), json!(tier.as_str()))].into();
        self.journal.append(Body::Set { values }).map(|_| ())
    }

    /// The next attempt; a child thinks as hard as `effort` says there, and at least hard.
    async fn tries_anew(&mut self, found: &Found<'_>, effort: Effort) -> Result<(), LogError> {
        let attempt = found.item.attempt.saturating_add(1);
        let effort = self.lead().map(|_| effort.max(Effort::High));
        let set = Changed {
            attempt: Some(attempt),
            effort,
            ..Changed::default()
        };
        self.sets(found.item, set)?;
        let again = found.again(attempt);
        match self.lead() {
            Some(_) => self.starts_afresh(found, &again).await,
            None => self.goes_over_it(found, again),
        }
    }

    /// In the conversation as it is.
    fn goes_over_it(&self, found: &Found<'_>, again: String) -> Result<(), LogError> {
        let quoted = Some(found.printed.to_owned()).filter(|printed| !printed.is_empty());
        let told = facts::tell("again", json!(found.item.id), again, quoted);
        self.journal.append(told).map(|_| ())
    }

    /// Somebody has looked at what this session made and found it wanting: before anything else is
    /// asked of the model, that begins anew.
    pub(super) async fn takes_back(&mut self) -> Result<(), LogError> {
        let wanting = self.journal.list(|list| {
            let mut own = own_of(list);
            own.find(|item| item.is_wanting && item.stage == Stage::New)
                .cloned()
        });
        match wanting {
            Some(item) => self.takes_up(&Found::seen(&item)).await,
            None => Ok(()),
        }
    }

    async fn takes_up(&mut self, found: &Found<'_>) -> Result<(), LogError> {
        match self.lead() {
            Some(_) => self.is_tried_again(found).await,
            // Whoever is led by nobody goes on for as long as the person says that it is wrong.
            None => self.tries_anew(found, Effort::High).await,
        }
    }

    async fn is_tried_again(&mut self, found: &Found<'_>) -> Result<(), LogError> {
        match self.begins_anew(found).await? {
            Next::Begun => Ok(()),
            Next::Nobody => self.gives_up(found.item, found.for_good()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_model_tries_once_more_and_the_strongest_three_times_in_all() {
        let up = Some(Tier::T2);
        assert_eq!(after(1, up), Then::Again);
        assert_eq!(after(2, up), Then::Up(Tier::T2));
        assert_eq!(after(2, None), Then::Again);
        assert_eq!(after(3, None), Then::Rest);
    }
}
