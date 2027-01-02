//! What a stream has given so far: the messages, the state, the run. A terminal draws this, and a
//! viewer that comes later is given it whole and goes on from there.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::OURS;
use super::event::{Event, Kind, Message, Object, Role, RunStarted};
use super::patch;
use super::rules::Rules;

/// How many events back a viewer begins that opens a long session.
pub const STRETCH: u64 = 5000;

mod back;
mod talk;

use talk::Talk;

pub use back::{Back, Stretches, blocks_of, is_owner};

#[derive(Debug)]
pub struct Screen {
    rules: Rules,
    talk: Talk,
    state: Value,
    /// The run that is open, or was last.
    run: Option<RunStarted>,
    /// How the last run ended.
    end: Option<Event>,
    open: Open,
}

/// What a run has begun and not ended.
#[derive(Debug, Default)]
struct Open {
    /// Texts and thoughts that are being written.
    writing: BTreeSet<String>,
    /// Calls whose arguments are.
    calling: BTreeSet<String>,
    /// Spans of thinking.
    spans: BTreeSet<String>,
    /// Subagents, each with the event that named it.
    agents: BTreeMap<String, Event>,
    /// Steps, each with the event that began it.
    steps: BTreeMap<String, Event>,
}

impl Open {
    fn take(&mut self, event: &Event) {
        self.of_agent(event);
        self.of_step(event);
        self.of_words(&event.is);
    }

    fn of_words(&mut self, is: &Kind) {
        match is {
            Kind::TextMessageStart { message_id: id, .. }
            | Kind::ReasoningMessageStart { message_id: id, .. } => {
                self.writing.insert(id.clone());
            }
            Kind::TextMessageEnd { message_id: id }
            | Kind::ReasoningMessageEnd { message_id: id } => {
                self.writing.remove(id);
            }
            Kind::ToolCallStart {
                tool_call_id: id, ..
            } => {
                self.calling.insert(id.clone());
            }
            Kind::ToolCallEnd { tool_call_id: id } => {
                self.calling.remove(id);
            }
            Kind::ReasoningStart { message_id: id } => {
                self.spans.insert(id.clone());
            }
            Kind::ReasoningEnd { message_id: id } => {
                self.spans.remove(id);
            }
            Kind::RunFinished(_) | Kind::RunError { .. } => {
                self.writing.clear();
                self.calling.clear();
                self.spans.clear();
                self.agents.clear();
                self.steps.clear();
            }
            _ => {}
        }
    }

    fn of_step(&mut self, event: &Event) {
        match &event.is {
            Kind::StepStarted { step_name } => {
                self.steps.insert(step_name.clone(), event.clone());
            }
            Kind::StepFinished { step_name } => {
                self.steps.remove(step_name);
            }
            _ => {}
        }
    }

    fn of_agent(&mut self, event: &Event) {
        let Some(id) = &event.subagent_run_id else {
            return;
        };
        match event.is {
            Kind::SubagentStarted { .. } => {
                self.agents.insert(id.clone(), event.clone());
            }
            Kind::SubagentFinished { .. } | Kind::SubagentError { .. } => {
                self.agents.remove(id);
            }
            _ => {}
        }
    }
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            rules: Rules::default(),
            talk: Talk::default(),
            state: json!({}),
            run: None,
            end: None,
            open: Open::default(),
        }
    }
}

impl Screen {
    #[must_use]
    pub fn messages(&self) -> &[Message] {
        self.talk.messages()
    }

    #[must_use]
    pub fn message(&self, id: &str) -> Option<&Message> {
        self.talk.message(id)
    }

    /// The message or activity that shows what the log has under that id: words, a line that the
    /// harness answered, or a question.
    #[must_use]
    pub fn of_item(&self, id: &str) -> Option<&Message> {
        let is_it = |message: &&Message| message.field("id").is_some_and(|item| item == id);
        let shown = || self.messages().iter().rev().find(is_it);
        self.message(id).or_else(shown)
    }

    /// The message that holds the call of that id.
    #[must_use]
    pub fn caller(&self, call: &str) -> Option<&Message> {
        self.talk.caller(call)
    }

    #[must_use]
    pub const fn state(&self) -> &Value {
        &self.state
    }

    /// How the last run ended; `None` while one is open.
    #[must_use]
    pub const fn end(&self) -> Option<&Event> {
        self.end.as_ref()
    }

    /// Take one event. The error says which rule of the standard it breaks; what was read before it
    /// stands.
    pub fn take(&mut self, event: Event) -> Result<(), String> {
        let event = self.joined(event);
        self.rules.take(&event)?;
        self.open.take(&event);
        match event.is {
            Kind::RunStarted(run) => {
                self.run = Some(run);
                self.end = None;
            }
            Kind::RunFinished(_) | Kind::RunError { .. } => self.end = Some(event),
            Kind::MessagesSnapshot { messages } => self.talk = Talk::of(messages),
            Kind::StateSnapshot { snapshot } => self.state = snapshot,
            Kind::StateDelta { delta } => self.state = patch::applied(&self.state, &delta)?,
            _ => return self.talk.take(event),
        }
        Ok(())
    }

    /// The stream was cut and is opened again: it begins with a run, whatever was open before.
    pub fn is_opened_again(&mut self) {
        self.rules = Rules::default();
        self.open = Open::default();
    }

    fn messages_after(&self, after: u64) -> Event {
        let new = |message: &&Message| changed_at(message) > after;
        let messages: Vec<Message> = self.messages().iter().filter(new).cloned().collect();
        let before = self.messages().len().saturating_sub(messages.len());
        let marks = json!({ "after": after, "before": before });
        Event {
            metadata: Some(Object::from_iter([(OURS.to_owned(), marks)])),
            ..Kind::MessagesSnapshot { messages }.into()
        }
    }

    /// A snapshot of what came after an event, with what is held of what came before it.
    fn joined(&self, mut event: Event) -> Event {
        let after = ours(event.metadata.as_ref()).and_then(|marks| marks["after"].as_u64());
        if let Kind::MessagesSnapshot { messages } = &mut event.is
            && let Some(after) = after
        {
            *messages = joined(self.messages(), std::mem::take(messages), after);
        }
        event
    }

    /// The events that give another screen this, for a viewer that begins here: what comes after them
    /// is the rest of the same stream. The messages up to event `after` are left out, but for a
    /// question that is open or was answered since.
    #[must_use]
    pub fn again(&self, after: u64) -> Vec<Event> {
        let Some(run) = self.run.clone() else {
            return Vec::new();
        };
        let snapshot = self.state.clone();
        let mut out: Vec<Event> = vec![
            Kind::RunStarted(run).into(),
            self.messages_after(after),
            Kind::StateSnapshot { snapshot }.into(),
        ];
        out.extend(self.open.agents.values().cloned());
        out.extend(self.open.steps.values().cloned());
        let spans = self.open.spans.iter().cloned();
        out.extend(spans.map(|message_id| Kind::ReasoningStart { message_id }.into()));
        let writing = self.open.writing.iter().filter_map(|id| self.message(id));
        out.extend(writing.map(|message| Event::from(goes_on(message))));
        let calling = self.open.calling.iter();
        out.extend(calling.filter_map(|id| self.talk.call_again(id).map(Event::from)));
        out.extend(self.end.clone());
        out
    }
}

/// Those of `held` up to event `after`, with `new` in their place where one came again and behind
/// them where it did not.
fn joined(held: &[Message], new: Vec<Message>, after: u64) -> Vec<Message> {
    let by_id: BTreeMap<&str, &Message> = new.iter().map(|m| (m.id.as_str(), m)).collect();
    let is_before = |message: &Message| seq_of(message).is_some_and(|seq| seq <= after);
    let mut out: Vec<Message> = Vec::new();
    for message in held {
        let again = by_id.get(message.id.as_str()).copied();
        out.extend(
            again
                .or_else(|| is_before(message).then_some(message))
                .cloned(),
        );
    }
    let known: BTreeSet<String> = out.iter().map(|message| message.id.clone()).collect();
    out.extend(
        new.into_iter()
            .filter(|message| !known.contains(&message.id)),
    );
    out
}

/// What cdeck adds to the standard on a message or an event.
#[must_use]
pub fn ours(metadata: Option<&Object>) -> Option<&Value> {
    metadata?.get(OURS)
}

/// Whether what has these marks was taken back while it came.
#[must_use]
pub fn is_void(metadata: Option<&Object>) -> bool {
    ours(metadata).is_some_and(|marks| marks["void"] == true)
}

/// The event of the log that a message began with; none for one that is still on its way.
#[must_use]
pub fn seq_of(message: &Message) -> Option<u64> {
    let seq = |metadata| ours(metadata)?["seq"].as_u64();
    let call = || seq(message.tool_calls.first()?.metadata.as_ref());
    seq(message.metadata.as_ref()).or_else(call)
}

/// The last event that changed it: a later one than all others where more is to come.
fn changed_at(message: &Message) -> u64 {
    let seq = match (message.activity(), message.field("answer")) {
        (Some("asked"), answer) => answer.and_then(|answer| answer["seq"].as_u64()),
        _ => seq_of(message),
    };
    seq.unwrap_or(u64::MAX)
}

/// The start of a message that others already hold a part of.
fn goes_on(message: &Message) -> Kind {
    let message_id = message.id.clone();
    let role = message.role;
    if role == Role::Reasoning {
        return Kind::ReasoningMessageStart { message_id, role };
    }
    Kind::TextMessageStart {
        message_id,
        role,
        name: None,
    }
}
