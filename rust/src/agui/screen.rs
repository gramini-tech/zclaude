//! What a stream has given so far: the messages, the state, the run. A terminal draws this, and a
//! viewer that comes later is given it whole and goes on from there.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::event::{Event, Kind, Message, Role, RunStarted};
use super::patch;
use super::rules::Rules;

mod talk;

use talk::Talk;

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
}

impl Open {
    fn take(&mut self, event: &Event) {
        self.of_agent(event);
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

    /// The events that give another screen all of this, for a viewer that begins here: what comes
    /// after them is the rest of the same stream.
    #[must_use]
    pub fn again(&self) -> Vec<Event> {
        let Some(run) = self.run.clone() else {
            return Vec::new();
        };
        let messages = self.messages().to_vec();
        let snapshot = self.state.clone();
        let mut out: Vec<Event> = vec![
            Kind::RunStarted(run).into(),
            Kind::MessagesSnapshot { messages }.into(),
            Kind::StateSnapshot { snapshot }.into(),
        ];
        out.extend(self.open.agents.values().cloned());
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
