//! How a turn of the program ends, and how the program does.

use serde_json::Value;

use super::{Team, text};
use crate::session::event::{Body, Fault, TurnEnd};
use crate::session::log::LogError;

impl Team {
    /// A turn is over, with every prompt it took in.
    pub(super) fn ended(&mut self, line: &Value) -> Result<(), LogError> {
        let stopped = self.stop_by.take().is_some();
        self.speaking = None;
        self.read.clear();
        let how = how_it_ended(line, stopped);
        let read: Option<Vec<u64>> = line
            .get("user_message_uuids")
            .and_then(Value::as_array)
            .map(|all| {
                all.iter()
                    .filter_map(|uuid| self.record.known.get(uuid.as_str()?).copied())
                    .collect()
            });
        // What it was told in a turn of its own stands in its record as said, and ends with this.
        if read.as_ref().is_some_and(Vec::is_empty) || began_by_itself(line) {
            self.journal.append(Body::Ended { said: vec![], how })?;
        } else {
            self.journal
                .end(read.and_then(|read| read.into_iter().max()), how)?;
        }
        Ok(())
    }

    /// The program ended, though nobody asked it to.
    pub(super) fn gone(&mut self) -> Result<(), LogError> {
        let Some(program) = self.program.take() else {
            return Ok(());
        };
        self.background.clear();
        self.lost_helpers()?;
        self.wakes = false;
        self.void_asks()?;
        let how = if self.stop_by.take().is_some() {
            TurnEnd::Stopped
        } else {
            let words = program.last_words();
            let words = if words.is_empty() {
                "It said nothing about why.".to_owned()
            } else {
                words
            };
            TurnEnd::Failed(
                Fault::new(format!("Claude Code ended. {words}"))
                    .with_next("Say anything to go on."),
            )
        };
        self.journal.end(None, how)?;
        Ok(())
    }
}

/// Whether no prompt began the turn, such as one for a subagent that is done. It names none then.
fn began_by_itself(result: &Value) -> bool {
    result
        .pointer("/origin/kind")
        .is_some_and(|kind| kind == "task-notification")
}

fn how_it_ended(result: &Value, stopped: bool) -> TurnEnd {
    let failed = result.get("is_error").and_then(Value::as_bool) == Some(true)
        || text(result, "subtype").starts_with("error");
    if stopped {
        TurnEnd::Stopped
    } else if text(result, "stop_reason") == "refusal" {
        TurnEnd::Refused
    } else if failed {
        let errors = || {
            let all = result.get("errors").and_then(Value::as_array)?;
            Some(
                all.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        let why = match text(result, "result") {
            "" => errors().unwrap_or_else(|| text(result, "subtype").replace('_', " ")),
            said => said.to_owned(),
        };
        TurnEnd::Failed(Fault::new(why))
    } else {
        TurnEnd::Done
    }
}
