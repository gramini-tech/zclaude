//! What follows when the check of an item fails: the same model tries once more, then a stronger one
//! takes over, with what is known and without the conversation that led nowhere.

use serde_json::json;

use super::Loop;
use super::list::Track;
use crate::model::tiers::Tier;
use crate::native::tools::shell::Came;
use crate::session::event::Body;
use crate::session::ids::ItemId;
use crate::session::list::Item;
use crate::session::log::LogError;
use crate::session::options::TIER;

/// How often one whose check fails is sent back with the strongest model that it may have, and how
/// often with one below that before the next takes over.
const MOST: u32 = 2;
const BELOW: u32 = 1;

/// What follows when a check has failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Then {
    /// Nobody is left to try.
    Rest,
    Again,
    /// A stronger model goes on.
    Up(Tier),
}

/// After so many failures with this model; `up` is the next stronger one, if there may be one.
fn after(failed: u32, up: Option<Tier>) -> Then {
    let most = up.map_or(MOST, |_| BELOW);
    match up {
        _ if failed <= most => Then::Again,
        Some(tier) => Then::Up(tier),
        None => Then::Rest,
    }
}

/// What the model is told of it.
pub(super) fn told(check: &str, item: &ItemId, then: Then, came: Came) -> String {
    match then {
        Then::Rest => String::new(),
        Then::Again | Then::Up(_) if came == Came::Unknown => {
            let (words, advice) = came.words();
            format!("The check of {item}, `{check}`, {words}. {advice}")
        }
        Then::Again => format!(
            "The check of {item}, `{check}`, does not succeed, so it is not done. Find the cause and make it pass without changing what it checks, or `fail` it with what is in the way."
        ),
        Then::Up(_) => format!(
            "The check of {item}, `{check}`, still does not succeed after more than one try with a weaker model. Read what it says and what was changed, find the cause, and make it pass without changing what it checks, or `fail` it with what is in the way."
        ),
    }
}

impl Loop {
    pub(super) async fn then(&self, track: &mut Track, item: &Item) -> Result<Then, LogError> {
        let up_to = self.up_to().await?;
        let failed = track.failed.entry(item.id.clone()).or_default();
        *failed += 1;
        let then = after(*failed, self.next_up(up_to.as_deref()));
        if matches!(then, Then::Up(_)) {
            *failed = 0;
        }
        Ok(then)
    }

    /// The next stronger tier that this child may go on at.
    fn next_up(&self, up_to: Option<&str>) -> Option<Tier> {
        let most = Tier::parse(up_to?)?;
        let now = Tier::parse(self.chosen.tier.as_deref()?)?;
        now.above().filter(|next| *next >= most)
    }

    /// A stronger model goes on with `item` in a window of its own: with a whole conversation of
    /// failed tries before it, it does worse.
    pub(super) async fn go_up(
        &mut self,
        tier: Tier,
        item: &Item,
        check: &str,
        printed: &str,
    ) -> Result<(), LogError> {
        tracing::info!(%tier, "its check fails; a stronger model goes on");
        let values = [(TIER.to_owned(), json!(tier.as_str()))].into();
        self.journal.append(Body::Set { values })?;
        self.starts_afresh(item, check, printed).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_model_tries_once_more_and_the_strongest_twice() {
        let up = Some(Tier::T2);
        assert_eq!(after(1, up), Then::Again);
        assert_eq!(after(2, up), Then::Up(Tier::T2));
        assert_eq!(after(2, None), Then::Again);
        assert_eq!(after(3, None), Then::Rest);
    }
}
