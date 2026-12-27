//! The next item begins with the first call that works on it.

use super::super::Loop;
use super::checks::acts;
use super::written;
use crate::model::kinds::Kind;
use crate::native::opinion::{command_of, shows_line};
use crate::native::wake::now_ms;
use crate::session::event::{Author, Call};
use crate::session::list::{Item, ListChange, Stage};
use crate::session::log::LogError;

/// Whether `call` is work on `item`, as far as that shows before it has run.
pub(super) fn is_work(item: &Item, call: &Call) -> bool {
    let name = call.name.as_str();
    if item.add.kind.is_none_or(Kind::needs_paths) {
        let line = command_of(name, &call.input).map(shows_line);
        name == "edit" || line.is_some_and(acts)
    } else {
        matches!(name, "look" | "shell" | "web" | "more" | "edit")
    }
}

impl Loop {
    /// The first call that works on the next item begins it, as it starts: it may take long.
    pub(in crate::native::turn) fn begins(&self, called: &[Call]) -> Result<(), LogError> {
        if self.cx.past.is_off() {
            return Ok(());
        }
        self.begin_next(|next| called.iter().any(|call| is_work(next, call)))
    }

    pub(super) fn begin_next(&self, is_at_it: impl Fn(&Item) -> bool) -> Result<(), LogError> {
        let next = self.journal.list(|list| {
            let queue = list.at(now_ms()).queue();
            let next = queue.first()?;
            (next.stage == Stage::New && is_at_it(next)).then(|| next.id.clone())
        });
        let Some(next) = next else {
            return Ok(());
        };
        let by = Some(Author::Harness);
        written(self.journal.say_of(&next, ListChange::Start, by))
    }
}
