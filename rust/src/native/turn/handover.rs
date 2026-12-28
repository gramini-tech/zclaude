//! The hand-over within a request. The model that a session is set to reads, decides and changes until a
//! check has passed on that; what is left is mostly running things and small repairs, and a weaker
//! model finishes it where the person has named one. It gives the work back when a check fails twice
//! in a row, or when the turn would end short of something, and the first one then ends it. The
//! conversation goes on as it is and says nothing of this; the log does.

use serde_json::{Value, json};

use super::Loop;
use super::beside::Ran;
use crate::model::tiers::Tier;
use crate::native::facts;
use crate::native::opinion::{Shows, command_of, shows_line};
use crate::session::event::{Body, RunEnd};
use crate::session::ids::SessionId;
use crate::session::log::LogError;

/// Who has the request, as the log names it: a tier, or `false` once it was given back.
const KEY: &str = "finisher";
/// So many checks in a row may fail before the work goes back.
const MISSES: u32 = 2;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum At {
    /// The model that the session is set to.
    #[default]
    First,
    Finisher(Tier),
    /// The first one again, to the end of the request.
    Back,
}

/// Who has the request, and what decides when that changes.
#[derive(Debug, Default)]
pub(super) struct Hand {
    at: At,
    has_changed: bool,
    misses: u32,
}

impl Hand {
    /// The tier that finishes, while it is at it.
    pub(super) const fn tier(&self) -> Option<&'static str> {
        match self.at {
            At::Finisher(tier) => Some(tier.as_str()),
            At::First | At::Back => None,
        }
    }

    /// As the log has it: each message of whoever leads begins with the first model again.
    pub(super) fn take(&mut self, body: &Body, parent: Option<&SessionId>) {
        match body {
            Body::Said { by, .. } if by.leads(parent) => {
                (self.at, self.has_changed, self.misses) = (At::First, false, 0);
            }
            Body::Told { key, value, .. } if key == KEY => {
                let tier = value.as_str().and_then(Tier::parse);
                self.at = tier.map_or(At::Back, At::Finisher);
            }
            _ => {}
        }
    }

    /// A call has run; `passed` says what came of a test. Whether somebody else goes on: `to`
    /// after the first test that passes on what was changed, the first one after misses in a row.
    fn follows(&mut self, has_changed: bool, passed: Option<bool>, to: Tier) -> bool {
        self.has_changed |= has_changed;
        let was = self.at;
        match passed {
            Some(true) => self.misses = 0,
            Some(false) => self.misses += 1,
            None => return false,
        }
        self.at = match was {
            At::First if self.has_changed && self.misses == 0 => At::Finisher(to),
            At::Finisher(_) if self.misses >= MISSES => At::Back,
            at => at,
        };
        self.at != was
    }
}

/// What came of a call that ran a test.
fn passed(ran: &Ran) -> Option<bool> {
    let line = command_of(&ran.call.name, &ran.call.input)?;
    if shows_line(line) != Shows::Test {
        return None;
    }
    match ran.how {
        RunEnd::Ok => Some(true),
        RunEnd::Failed { .. } => Some(false),
        _ => None,
    }
}

impl Loop {
    /// Who finishes, where the person has named a weaker model than the one that begins. Whoever leads
    /// a child decides that by itself.
    fn finisher(&self) -> Option<Tier> {
        let to = self.chosen.finish.as_deref().and_then(Tier::parse)?;
        let is_weaker = Tier::parse(self.tier()).is_some_and(|first| to > first);
        (is_weaker && self.journal.opened().parent.is_none()).then_some(to)
    }

    /// A call has run: whoever goes on from here may be another.
    pub(super) fn hands_over(&mut self, ran: &Ran) -> Result<(), LogError> {
        let Some(to) = self.finisher() else {
            return Ok(());
        };
        let has_moved = self.hand.follows(ran.has_changed, passed(ran), to);
        if has_moved { self.is_with() } else { Ok(()) }
    }

    /// The turn would have ended short of something: the first model sees to that.
    pub(super) fn takes_over(&mut self) -> Result<(), LogError> {
        if self.hand.tier().is_none() {
            return Ok(());
        }
        self.hand.at = At::Back;
        self.is_with()
    }

    /// On record: who goes on.
    fn is_with(&self) -> Result<(), LogError> {
        let value = self.hand.tier().map_or(json!(false), Value::from);
        let told = facts::tell(KEY, value, String::new(), None);
        self.journal.append(told).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::Author;

    #[test]
    fn a_weaker_model_takes_over_on_the_first_pass_and_gives_back_after_two_misses() {
        let mut hand = Hand::default();
        let mut runs = |has_changed, passed| {
            let has_moved = hand.follows(has_changed, passed, Tier::T3);
            (has_moved, hand.tier())
        };
        assert_eq!(
            runs(false, Some(true)),
            (false, None),
            "nothing is changed yet"
        );
        assert_eq!(runs(true, None), (false, None));
        assert_eq!(runs(false, Some(false)), (false, None));
        assert_eq!(runs(true, Some(true)), (true, Some("T3")));
        assert_eq!(runs(true, Some(false)), (false, Some("T3")));
        assert_eq!(runs(true, Some(true)), (false, Some("T3")), "not in a row");
        assert_eq!(runs(true, Some(false)), (false, Some("T3")));
        assert_eq!(runs(true, Some(false)), (true, None));
        assert_eq!(runs(true, Some(true)), (false, None), "once a request");
    }

    #[test]
    fn the_log_says_who_has_it() {
        let mut hand = Hand::default();
        let mut read = |body: Body| {
            hand.take(&body, None);
            hand.at
        };
        let with = |value: Value| facts::tell(KEY, value, String::new(), None);
        assert_eq!(read(with(json!("T4"))), At::Finisher(Tier::T4));
        assert_eq!(read(with(json!(false))), At::Back);
        let said = Body::Said {
            id: "i".into(),
            by: Author::Owner { at: "deck".into() },
            content: vec![],
        };
        assert_eq!(read(said), At::First);
    }
}
