//! The end of a child's turn: its work is judged by the command that its brief names.

use std::time::Duration;

use serde_json::json;

use super::Loop;
use crate::model::tiers::Tier;
use crate::native::facts;
use crate::native::team::{Brief, CHECKED};
use crate::native::tools::shell::quietly;
use crate::session::event::Body;
use crate::session::log::LogError;
use crate::session::options::TIER;

/// How often a child whose check fails is sent back to the strongest model it may have, and how often
/// to one below that before the next takes over.
const MOST: u32 = 2;
const BELOW: u32 = 1;
/// How long the check may take.
const LIMIT: Duration = Duration::from_mins(15);

/// How the check of a child's brief stands in this turn.
#[derive(Debug)]
pub(super) struct Check {
    failed: u32,
    /// Something was done since it was last run.
    pub is_open: bool,
}

impl Default for Check {
    fn default() -> Self {
        Self {
            failed: 0,
            is_open: true,
        }
    }
}

/// What follows when the check was run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// It passed, or nobody is left to try.
    Rest,
    Again,
    /// A stronger model goes on.
    Up(Tier),
}

impl Check {
    /// `up` is the next stronger tier, where the child may have one.
    fn then(&mut self, is_ok: bool, up: Option<Tier>) -> Then {
        if is_ok {
            return Then::Rest;
        }
        self.failed += 1;
        match up {
            _ if self.failed <= up.map_or(MOST, |_| BELOW) => Then::Again,
            Some(tier) => {
                self.failed = 0;
                Then::Up(tier)
            }
            None => Then::Rest,
        }
    }
}

/// What a child is told of its check.
fn told(check: &str, then: Then) -> String {
    match then {
        Then::Rest => String::new(),
        Then::Again => format!(
            "The check of your brief, `{check}`, does not succeed, so you are not done. Find the cause and make it pass without changing what it checks, or say plainly what is in the way."
        ),
        Then::Up(_) => format!(
            "The check of your brief, `{check}`, still does not succeed after more than one try. You are a stronger model than the one that did the work so far. Do not take its account for granted: read what the check says and what was changed, find the cause, and make it pass without changing what it checks, or say plainly what is in the way."
        ),
    }
}

impl Loop {
    /// Run the check of a child's brief, whatever the child says of its work; whether it is told
    /// that it failed and goes on.
    pub(super) async fn is_not_done(&self, mind: &mut Check) -> Result<bool, LogError> {
        let Some((check, up_to)) = self.due(mind)? else {
            return Ok(false);
        };
        let (command, cx) = (check.clone(), self.cx.clone());
        let ran = tokio::task::spawn_blocking(move || quietly(&command, LIMIT, &cx));
        let (is_ok, output) = ran.await.unwrap_or_else(|error| (false, error.to_string()));
        if self.cx.cancel.is_cancelled() {
            return Ok(false);
        }
        let then = mind.then(is_ok, self.next_up(up_to.as_deref()));
        let quoted = (then != Then::Rest).then_some(output);
        let ran = json!({ "ran": check, "ok": is_ok });
        let checked = facts::tell(CHECKED, ran, told(&check, then), quoted);
        self.journal.append(checked)?;
        self.go_up(then)?;
        Ok(then != Then::Rest)
    }

    /// The check that is to be run now, and how far up the child may go.
    fn due(&self, mind: &mut Check) -> Result<Option<(String, Option<String>)>, LogError> {
        if self.journal.opened().parent.is_none() || !std::mem::take(&mut mind.is_open) {
            return Ok(None);
        }
        let brief = Brief::of(&self.journal.events()?);
        Ok(brief.and_then(|brief| Some((brief.check?, brief.up_to))))
    }

    fn go_up(&self, then: Then) -> Result<(), LogError> {
        if let Then::Up(tier) = then {
            tracing::info!(%tier, "its check fails; a stronger model goes on");
            let values = [(TIER.to_owned(), json!(tier.as_str()))].into();
            self.journal.append(Body::Set { values })?;
        }
        Ok(())
    }

    /// The next stronger tier that this child may go on at.
    fn next_up(&self, up_to: Option<&str>) -> Option<Tier> {
        let most = Tier::parse(up_to?)?;
        let now = Tier::parse(self.chosen.tier.as_deref()?)?;
        now.above().filter(|next| *next >= most)
    }
}
