//! The subagents that it has at work beside its turn. Its turn ends while they go on; when one is
//! done it begins a turn of its own, whose words are the answer. So long nothing is over.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Team, text};
use crate::native::facts;
use crate::session::log::LogError;
use crate::session::reading::{Glance, HELPERS};

/// What it lists as its subagents' work. A command in the background is none: a server that it has
/// started does not end by itself.
const KINDS: [&str; 2] = ["local_agent", "local_workflow"];
/// After the last of them it says something soon, or not at all: one that was stopped is no news.
const SILENT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(super) struct Helpers {
    now: u64,
    /// As the log has it.
    told: u64,
    /// When it last said anything.
    heard: Option<Instant>,
}

impl Helpers {
    /// As the log has them, left by the worker before this one.
    pub(super) fn left_in(glance: &Glance) -> Self {
        Self {
            told: glance.helpers(),
            ..Self::default()
        }
    }

    /// Whether fewer are at work than the log says, and no word of that will come.
    fn is_silent(&self) -> bool {
        let since = self.heard.map(|at| at.elapsed());
        self.now < self.told && since.is_none_or(|since| since >= SILENT)
    }
}

fn at_work(line: &Value) -> Option<u64> {
    let tasks = line.get("tasks")?.as_array()?;
    let is_one = |task: &&Value| KINDS.contains(&text(task, "task_type"));
    u64::try_from(tasks.iter().filter(is_one).count()).ok()
}

impl Team {
    /// More of them are told at once: the end of the turn may be its next line.
    pub(super) fn hears_of_helpers(&mut self, line: &Value) -> Result<(), LogError> {
        self.helpers.heard = Some(Instant::now());
        if text(line, "subtype") == "background_tasks_changed"
            && let Some(now) = at_work(line)
        {
            self.helpers.now = now;
        }
        if self.helpers.now > self.helpers.told {
            self.tell_helpers()?;
        }
        Ok(())
    }

    /// At the end of a turn, `result`: what they have found is said in it, unless more turns wait.
    pub(super) fn has_said_all(&mut self, result: &Value) -> Result<(), LogError> {
        let waiting = result.get("queued_turn_count").and_then(Value::as_u64);
        if waiting.unwrap_or(0) == 0 {
            self.tell_helpers()?;
        }
        Ok(())
    }

    pub(super) fn looks_after_helpers(&mut self) -> Result<(), LogError> {
        if self.helpers.is_silent() {
            self.tell_helpers()?;
        }
        Ok(())
    }

    /// The program is gone, and they with it.
    pub(super) fn lost_helpers(&mut self) -> Result<(), LogError> {
        self.helpers.now = 0;
        self.tell_helpers()
    }

    fn tell_helpers(&mut self) -> Result<(), LogError> {
        let helpers = &mut self.helpers;
        if helpers.now != helpers.told {
            helpers.told = helpers.now;
            let told = facts::tell(HELPERS, json!(helpers.now), String::new(), None);
            self.journal.append(told)?;
        }
        Ok(())
    }
}
