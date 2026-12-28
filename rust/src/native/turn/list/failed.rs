//! What follows when a check fails: the item is begun anew or given up, and what was done before is
//! called undone.

use serde_json::json;

use super::super::Loop;
use super::super::climb::{Found, Next};
use super::checks::Due;
use super::{Track, written};
use crate::native::facts;
use crate::native::team::CHECKED;
use crate::native::tools::shell::Came;
use crate::session::event::Author;
use crate::session::list::{Failure, Item, ListChange, Stage};
use crate::session::log::LogError;

/// So often whoever works on an item is told that its check takes too long.
const LONG: u32 = 2;

/// The end of what a command printed, for whoever decides what follows.
fn tail(printed: &str) -> String {
    let lines: Vec<&str> = printed.trim().lines().collect();
    let last = lines
        .get(lines.len().saturating_sub(3)..)
        .unwrap_or_default();
    let last = last.join(" / ");
    let from = last.ceil_char_boundary(last.len().saturating_sub(300));
    last.get(from..).unwrap_or_default().to_owned()
}

impl Loop {
    /// On record: what the check of `item` came to, and what the model is told of it.
    pub(super) fn checked(
        &self,
        item: &Item,
        command: &str,
        is_ok: bool,
        text: String,
        quoted: Option<String>,
    ) -> Result<(), LogError> {
        let ran = json!({ "item": item.id, "ran": command, "ok": is_ok });
        let body = facts::tell(CHECKED, ran, text, quoted);
        self.journal.append(body).map(|_| ())
    }

    pub(super) async fn has_failed(
        &mut self,
        track: &mut Track,
        one: &Due,
        (came, printed): (Came, String),
    ) -> Result<bool, LogError> {
        let is_broken = self.is_broken(one, came, &printed)?;
        // Whoever was started for one thing is judged by it, whether it has begun or not.
        let mut going = one.items.iter();
        let going =
            going.find(|item| item.stage == Stage::Going || (item.is_open() && item.by.is_some()));
        let goes_on = match going {
            Some(item) => {
                self.goes_on(track, item, &one.command, (came, printed))
                    .await?
            }
            None => false,
        };
        Ok(is_broken || goes_on)
    }

    /// Whether what was verified is not done any more; the model is told.
    fn is_broken(&self, one: &Due, came: Came, printed: &str) -> Result<bool, LogError> {
        let verified = one.items.iter();
        let verified = verified.filter(|item| item.stage == Stage::Verified);
        let undone: Vec<&str> = verified.map(|item| item.id.as_str()).collect();
        if undone.is_empty() {
            return Ok(false);
        }
        let why = match came {
            Came::Unknown => "its check took too long after later changes",
            _ => "its check fails after later changes",
        };
        self.is_undone(&one.items, why)?;
        let (words, advice) = came.words();
        let text = format!(
            "{} was done, and something has changed since: `{}` {words}. {advice}",
            undone.join(", "),
            one.command
        );
        let quoted = Some(printed.to_owned()).filter(|printed| !printed.is_empty());
        let told = facts::tell("undone", json!(undone), text, quoted);
        self.journal.append(told)?;
        Ok(true)
    }

    /// The check of what is in hand fails: whether somebody tries again.
    async fn goes_on(
        &mut self,
        track: &mut Track,
        item: &Item,
        check: &str,
        (came, printed): (Came, String),
    ) -> Result<bool, LogError> {
        let long = track.failed.entry(item.id.clone()).or_default();
        if came == Came::Unknown {
            *long += 1;
            return self.took_too_long(item, check, *long);
        }
        self.checked(item, check, false, String::new(), None)?;
        let found = Found {
            item,
            what: format!("its check, `{check}`, does not succeed."),
            printed: &printed,
        };
        let goes_on = self.begins_anew(&found).await? == Next::Begun;
        if !goes_on {
            self.gives_up(item, Failure::Check(tail(&printed)))?;
        }
        Ok(goes_on)
    }

    /// Nobody knows whether the check passes, which says nothing against what was made.
    fn took_too_long(&self, item: &Item, check: &str, times: u32) -> Result<bool, LogError> {
        let (words, advice) = Came::Unknown.words();
        let goes_on = times <= LONG;
        let text = format!("The check of {}, `{check}`, {words}. {advice}", item.id);
        let text = if goes_on { text } else { String::new() };
        self.checked(item, check, false, text, None)?;
        if !goes_on {
            self.gives_up(item, Failure::Check(words.to_owned()))?;
        }
        Ok(goes_on)
    }

    /// `item` ends without a result, whether anybody has said that it was begun or not.
    pub(in crate::native::turn) fn gives_up(
        &self,
        item: &Item,
        why: Failure,
    ) -> Result<(), LogError> {
        let by = Some(Author::Harness);
        written(self.journal.say_of(&item.id, ListChange::Fail { why }, by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_what_was_printed_is_kept_short() {
        assert_eq!(tail("a\nb\nc\nd\n"), "b / c / d");
        assert_eq!(tail(&"ä".repeat(400)).chars().count(), 150);
    }
}
