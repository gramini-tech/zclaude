//! One run of a session, for the program that asked for it by the standard: under the names that it
//! gave, from the first event to the last. The stream that our own screens read goes on for ever.

use serde_json::Value;

use super::OURS;
use super::event::{
    Event as Told, Kind, Outcome, RunFinished, RunStarted, SubagentOutcome, TokenUsage, VERSION,
};
use super::screen::{Screen, seq_of};

/// What the run is called, and what it is about.
#[derive(Debug, Default)]
pub struct Asked {
    pub thread: String,
    pub run: String,
    /// What the person said in it, by its ids. The run goes on until the agent has read all of it.
    pub said: Vec<String>,
    /// Those of it, and the answers, that the session has not taken yet.
    pub waits: Vec<String>,
    /// What of the request was left out, and why.
    pub left_out: Vec<Value>,
}

#[derive(Debug)]
pub struct Led {
    asked: Asked,
    /// The events before this one are left out of the messages.
    after: u64,
    screen: Screen,
    has_begun: bool,
    is_over: bool,
    /// Subagents that wait, as was told where a run of the session ended and this one did not.
    paused: Vec<Told>,
    /// What those runs of the session have used that did not end this one.
    used: Vec<TokenUsage>,
}

impl Led {
    /// `screen` is where the session stands.
    #[must_use]
    pub const fn of(asked: Asked, screen: Screen, after: u64) -> Self {
        Self {
            asked,
            after,
            screen,
            has_begun: false,
            is_over: false,
            paused: Vec::new(),
            used: Vec::new(),
        }
    }

    #[must_use]
    pub const fn is_over(&self) -> bool {
        self.is_over
    }

    /// What the program is told of what the session tells. It is told nothing until the session has
    /// taken what it was sent.
    pub fn take(&mut self, told: Vec<Told>) -> Vec<Told> {
        let mut out = self.begin();
        for one in told {
            if let Err(rule) = self.screen.take(one.clone()) {
                tracing::warn!(%rule, "an event was told against the standard");
            }
            if self.has_begun {
                self.pass(one, &mut out);
            } else {
                out.extend(self.begin());
            }
        }
        out
    }

    fn begin(&mut self) -> Vec<Told> {
        let mut out = Vec::new();
        let has_all = || {
            self.asked
                .waits
                .iter()
                .all(|id| has_taken(&self.screen, id))
        };
        if !self.has_begun && has_all() {
            for one in self.screen.again(self.after) {
                self.pass(one, &mut out);
            }
        }
        out
    }

    fn pass(&mut self, told: Told, out: &mut Vec<Told>) {
        match &told.is {
            _ if self.is_over => {}
            Kind::RunStarted(_) => self.starts(out),
            Kind::RunFinished(_) | Kind::RunError { .. } => self.ends(told, out),
            Kind::SubagentFinished {
                outcome: Some(SubagentOutcome::Suspended { .. }),
                ..
            } => self.paused.push(told),
            Kind::SubagentStarted { .. } => {
                let paused = self.paused.len();
                self.paused
                    .retain(|one| one.subagent_run_id != told.subagent_run_id);
                out.extend((paused == self.paused.len()).then_some(told));
            }
            _ => out.push(told),
        }
    }

    fn starts(&mut self, out: &mut Vec<Told>) {
        if std::mem::replace(&mut self.has_begun, true) {
            return;
        }
        let started = RunStarted {
            thread_id: self.asked.thread.clone(),
            run_id: self.asked.run.clone(),
            protocol_version: Some(VERSION.to_owned()),
        };
        out.push(Kind::RunStarted(started).into());
        let left_out = self.asked.left_out.drain(..);
        out.extend(left_out.map(|value| Told::from(left_out_as(value, &self.screen))));
    }

    /// A turn that ends before the agent has read what was said in this run is not its end. A question
    /// on which all stands still always is.
    fn ends(&mut self, mut told: Told, out: &mut Vec<Told>) {
        let is_asked = matches!(&told.is, Kind::RunFinished(end)
            if matches!(end.outcome, Some(Outcome::Interrupt { .. })));
        if let Kind::RunFinished(RunFinished { usage, .. }) | Kind::RunError { usage, .. } =
            &mut told.is
        {
            for more in std::mem::take(usage) {
                TokenUsage::count(&mut self.used, more);
            }
            if !is_asked && self.is_unread() {
                return;
            }
            *usage = std::mem::take(&mut self.used);
        }
        if let Kind::RunFinished(RunFinished {
            thread_id, run_id, ..
        }) = &mut told.is
        {
            thread_id.clone_from(&self.asked.thread);
            run_id.clone_from(&self.asked.run);
        }
        out.append(&mut self.paused);
        out.push(told);
        self.is_over = true;
    }

    fn is_unread(&self) -> bool {
        let held = self.screen.state().get("held").and_then(Value::as_array);
        let is_ours = |id: &Value| self.asked.said.iter().any(|said| id == said.as_str());
        held.is_some_and(|held| held.iter().any(is_ours))
    }
}

/// Whether the session shows what was sent under that id: words, a line that the harness answered, or
/// a question with its answer.
fn has_taken(screen: &Screen, id: &str) -> bool {
    screen
        .of_item(id)
        .is_some_and(|message| match message.activity() {
            Some("asked") => message.field("answer").is_some(),
            _ => seq_of(message).is_some(),
        })
}

/// For a question that was answered elsewhere: also by whom, and what.
fn left_out_as(mut value: Value, screen: &Screen) -> Kind {
    let id = value.get("interruptId").and_then(Value::as_str);
    let answer = id
        .and_then(|id| screen.of_item(id)?.field("answer"))
        .cloned();
    if let (Some(fields), Some(answer)) = (value.as_object_mut(), answer) {
        fields.insert("answer".to_owned(), answer);
    }
    Kind::Custom {
        name: format!("{OURS}.left_out"),
        value,
    }
}
