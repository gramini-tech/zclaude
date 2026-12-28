//! The hand-over within a request. To decide what is built, and to judge what was built, is thought
//! about as hard as the session is set to; to write it takes less. Once it is settled what is
//! wanted and how it is built, whoever writes goes on: the same model with less thought, or a
//! weaker one. When the writing is done, or when a test still fails after three repairs, the first
//! one has it back, judges all of it and ends the request. The conversation is one throughout.

use serde_json::{Value, json};

use super::Loop;
use super::beside::Ran;
use crate::native::command::parts;
use crate::native::facts;
use crate::native::gate::mode::Mode;
use crate::native::opinion::{Shows, command_of, shows};
use crate::native::tools::list::product::{is_due, is_settled_by};
use crate::session::event::{Body, RunEnd};
use crate::session::ids::SessionId;
use crate::session::log::LogError;

/// Who has the request, as the log names it: whoever writes, or `false` once it was given back.
const KEY: &str = "writer";
/// So many repairs in a row may leave a test failing before the work goes back.
const MISSES: u32 = 3;
const JUDGE: &str = "The code is written, and now it is judged. Look at the whole diff in one call and hold it against each sentence of the request: what is missing, what is named or behaves otherwise than asked, what somebody who uses it from outside would trip over. Repair what is wrong, run the tests of that, and end with your message to the user.";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum At {
    /// It is being decided what is built.
    #[default]
    Deciding,
    Writing,
    /// The first one again, to the end of the request.
    Judging,
}

/// Who has the request, and what decides when that changes.
#[derive(Debug, Default)]
pub(super) struct Hand {
    at: At,
    /// Something was changed that no test has run on yet.
    has_changed: bool,
    misses: u32,
}

impl Hand {
    pub(super) const fn is_with_the_writer(&self) -> bool {
        matches!(self.at, At::Writing)
    }

    /// As the log has it: each message of whoever leads begins with the first one again.
    pub(super) fn take(&mut self, body: &Body, parent: Option<&SessionId>) {
        match body {
            Body::Said { by, .. } if by.leads(parent) => {
                (self.at, self.has_changed, self.misses) = (At::Deciding, false, 0);
            }
            Body::Told { key, value, .. } if key == KEY => {
                self.at = match value {
                    Value::Bool(false) => At::Judging,
                    _ => At::Writing,
                }
            }
            _ => {}
        }
    }

    /// It is decided what is built; whether somebody else goes on.
    fn decided(&mut self) -> bool {
        if !matches!(self.at, At::Deciding) {
            return false;
        }
        self.at = At::Writing;
        true
    }

    /// A call has run while it is written; `passed` says what came of a test. Whether the first one
    /// has to go on, because repairs do not help.
    fn is_stuck(&mut self, has_changed: bool, passed: Option<bool>) -> bool {
        self.has_changed |= has_changed && self.is_with_the_writer();
        let Some(has_passed) = passed.filter(|_| self.is_with_the_writer()) else {
            return false;
        };
        // The same test again on the same files says nothing new.
        let is_repair = std::mem::take(&mut self.has_changed);
        self.misses = if has_passed {
            0
        } else {
            self.misses + u32::from(is_repair)
        };
        self.misses >= MISSES
    }
}

/// What came of a line that ran a test, whatever else it did.
fn passed(line: &str, how: &RunEnd) -> Option<bool> {
    if !parts(line).iter().any(|part| shows(part) == Shows::Test) {
        return None;
    }
    match how {
        RunEnd::Ok => Some(true),
        RunEnd::Failed { .. } => Some(false),
        _ => None,
    }
}

impl Loop {
    /// A call has run: whoever goes on from here may be another.
    pub(super) fn hands_over(&mut self, ran: &Ran) -> Result<(), LogError> {
        if self.writer().is_none() {
            return Ok(());
        }
        if self.is_decided_by(ran) && self.hand.decided() {
            return self.is_with();
        }
        let line = command_of(&ran.call.name, &ran.call.input);
        let passed = line.and_then(|line| passed(line, &ran.how));
        if self.hand.is_stuck(ran.has_changed, passed) {
            self.takes_over()?;
        }
        Ok(())
    }

    /// Product settles what is wanted; where it does not have to, the first change says that it is
    /// known. A plan is decided when the person agrees to it.
    fn is_decided_by(&self, ran: &Ran) -> bool {
        let is_settled = ran.how == RunEnd::Ok && is_settled_by(&ran.call);
        let is_begun = ran.has_changed && !is_due(&self.cx);
        self.cx.gate.mode() != Mode::Plan && (is_settled || is_begun)
    }

    /// Whether the first one is to judge what was written, now that whoever wrote it is done.
    pub(super) fn judges(&mut self) -> Result<bool, LogError> {
        if !self.hand.is_with_the_writer() || self.waits() {
            return Ok(false);
        }
        self.takes_over()?;
        self.tell("judge", JUDGE)?;
        Ok(true)
    }

    /// The first one goes on, to the end of the request.
    pub(super) fn takes_over(&mut self) -> Result<(), LogError> {
        if !self.hand.is_with_the_writer() {
            return Ok(());
        }
        self.hand.at = At::Judging;
        self.is_with()
    }

    /// On record: who goes on.
    fn is_with(&self) -> Result<(), LogError> {
        let writer = self.writer().filter(|_| self.hand.is_with_the_writer());
        let value = writer.map_or(
            json!(false),
            |wish| json!({ "tier": wish.tier, "effort": wish.effort }),
        );
        let told = facts::tell(KEY, value, String::new(), None);
        self.journal.append(told).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::Author;

    #[test]
    fn it_is_decided_once_a_request_and_given_back_after_three_repairs() {
        let mut hand = Hand::default();
        assert!(!hand.is_stuck(true, Some(false)), "nobody writes yet");
        assert!(hand.decided());
        assert!(!hand.decided(), "once");
        let (pass, miss) = (Some(true), Some(false));
        assert!(!hand.is_stuck(true, miss));
        for _ in 0..4 {
            assert!(!hand.is_stuck(false, miss), "only looked again");
        }
        assert!(!hand.is_stuck(true, miss));
        assert!(!hand.is_stuck(true, pass), "begins anew");
        assert!(!hand.is_stuck(true, miss));
        assert!(!hand.is_stuck(true, None), "no test has run on it");
        assert!(!hand.is_stuck(true, miss));
        assert!(hand.is_stuck(true, miss));
    }

    #[test]
    fn the_log_says_who_has_it() {
        let mut hand = Hand::default();
        let mut read = |body: Body| {
            hand.take(&body, None);
            hand.at
        };
        let with = |value: Value| facts::tell(KEY, value, String::new(), None);
        let writer = json!({ "tier": "T2", "effort": "medium" });
        assert_eq!(read(with(writer)), At::Writing);
        assert_eq!(read(with(json!(false))), At::Judging);
        let said = Body::Said {
            id: "i".into(),
            by: Author::Owner { at: "deck".into() },
            content: vec![],
        };
        assert_eq!(read(said), At::Deciding);
    }

    #[test]
    fn a_test_counts_whatever_else_its_line_does() {
        let of = |line: &str, how: RunEnd| passed(line, &how);
        assert_eq!(
            of("gofmt -l vm && scripts/test.sh vm | tail -5", RunEnd::Ok),
            Some(true)
        );
        assert_eq!(
            of("scripts/test.sh vm", RunEnd::Failed { exit: Some(1) }),
            Some(false)
        );
        assert_eq!(of("gofmt -l vm", RunEnd::Ok), None);
    }
}
