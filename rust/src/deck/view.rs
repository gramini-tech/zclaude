//! A session as the terminal draws it: its AG-UI stream comes in, what is finished comes out as
//! lines for the scrollback, and what still stands (running calls, words on their way, asks, what
//! was said and not yet taken) is kept for the live rows. What of it counts is `agui`'s to say.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

mod lines;

use crate::agui::event::{Event, Kind, Message, Role, ToolCall};
use crate::agui::screen::{Back, Screen, is_owner, is_void};
use crate::native::tools::about::summary;
use crate::session::ask::Ask;
use crate::session::event::{Opened, Stop};
use crate::session::options::Chosen;
use crate::ui::blocks::Look;
use crate::ui::markdown::{self, DIM};

/// A call that has no result yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub name: String,
    pub about: String,
    pub since_ms: u64,
}

/// The state of the stream, as far as the terminal reads it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct State {
    opened: Option<Opened>,
    now: Now,
    set: Chosen,
    turn: bool,
    /// What was said during a turn and the model has not read, by the names of the messages.
    held: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Now {
    asks: Vec<Ask>,
    room: Option<u64>,
}

/// What one event of the stream brought.
#[derive(Debug, Default)]
pub struct Drawn {
    pub lines: Vec<String>,
    /// The messages that are whole now, or got an answer.
    pub messages: Vec<String>,
}

#[derive(Debug, Default)]
pub struct View {
    screen: Screen,
    state: State,
    calls: BTreeMap<String, Running>,
    /// What was printed: a message that comes again is not printed twice.
    printed: BTreeSet<String>,
    /// The words that are on their way.
    writing: Option<String>,
    is_thinking: bool,
    at_ms: Option<u64>,
}

impl View {
    /// Whether a turn is not over, also where it waits for an answer.
    #[must_use]
    pub fn working(&self) -> bool {
        self.state.turn
    }

    /// Whether the model is known to think, and when the last thing happened.
    #[must_use]
    pub const fn quiet(&self) -> (bool, Option<u64>) {
        (self.is_thinking, self.at_ms)
    }

    #[must_use]
    pub const fn opened(&self) -> Option<&Opened> {
        self.state.opened.as_ref()
    }

    /// What it is set to.
    #[must_use]
    pub const fn chosen(&self) -> &Chosen {
        &self.state.set
    }

    #[must_use]
    pub fn asks(&self) -> &[Ask] {
        &self.state.now.asks
    }

    pub fn running(&self) -> impl Iterator<Item = &Running> {
        self.calls.values()
    }

    /// What was said during a turn that the model has not read yet.
    pub fn held(&self) -> impl Iterator<Item = String> {
        let held = self.state.held.iter();
        held.filter_map(|id| Some(self.message(id)?.words()))
    }

    /// The words of the reply on its way.
    #[must_use]
    pub fn stream(&self) -> String {
        let writing = self.writing.as_ref().and_then(|id| self.message(id));
        writing.map(Message::words).unwrap_or_default()
    }

    #[must_use]
    pub fn message(&self, id: &str) -> Option<&Message> {
        self.screen.message(id)
    }

    /// The last reply but `back`, as it was written.
    #[must_use]
    pub fn reply(&self, back: usize) -> Option<String> {
        let mut replies = self.screen.messages().iter().rev().filter_map(reply_in);
        replies.nth(back)
    }

    #[must_use]
    pub const fn room(&self) -> Option<u64> {
        self.state.now.room
    }

    /// The prompts a rewind can go to: those of this conversation, as (event, text).
    #[must_use]
    pub fn prompts(&self) -> Vec<(u64, String)> {
        self.screen.prompts()
    }

    /// The files that going back to just before event `to` puts back.
    #[must_use]
    pub fn back_to(&self, to: u64) -> Vec<Back> {
        self.screen.back_to(to)
    }
}

fn reply_in(message: &Message) -> Option<String> {
    let is_reply = message.role == Role::Assistant && !is_void(message.metadata.as_ref());
    let words = is_reply.then(|| message.words())?;
    (!words.trim().is_empty()).then_some(words)
}

impl View {
    /// Take one event of the stream; what is finished because of it.
    pub fn take(&mut self, event: Event, look: Look) -> Drawn {
        let mut drawn = Drawn::default();
        self.at_ms = event.timestamp.or(self.at_ms);
        let is = event.is.clone();
        if let Err(rule) = self.screen.take(event) {
            tracing::warn!(%rule, "an event of the stream was left out");
            return drawn;
        }
        match is {
            Kind::StateSnapshot { .. } => {
                self.read_state();
                self.catch_up(look, &mut drawn);
            }
            Kind::StateDelta { .. } => self.let_go(look, &mut drawn),
            Kind::ReasoningStart { .. } => self.is_thinking = true,
            Kind::ReasoningEnd { .. } => self.is_thinking = false,
            Kind::TextMessageStart {
                message_id,
                role: Role::Assistant,
                ..
            } => self.writing = Some(message_id),
            Kind::TextMessageEnd { message_id } => {
                self.writing.take_if(|id| *id == message_id);
                self.print(&message_id, look, &mut drawn);
            }
            Kind::ToolCallEnd { tool_call_id } => self.begin(&tool_call_id),
            Kind::ToolCallResult { message_id, .. }
            | Kind::ActivitySnapshot { message_id, .. }
            | Kind::ActivityDelta { message_id, .. } => self.print(&message_id, look, &mut drawn),
            _ => {}
        }
        drawn
    }

    /// The stream was cut and is opened again: what was on its way comes again.
    pub fn is_opened_again(&mut self) {
        self.screen.is_opened_again();
        self.writing = None;
        self.is_thinking = false;
        self.calls.clear();
    }

    fn read_state(&mut self) {
        match State::deserialize(self.screen.state()) {
            Ok(state) => self.state = state,
            Err(error) => tracing::warn!(%error, "the state of a session could not be read"),
        }
    }

    /// Print what is not printed yet, and find the calls that still run.
    fn catch_up(&mut self, look: Look, drawn: &mut Drawn) {
        let all: Vec<String> = self
            .screen
            .messages()
            .iter()
            .map(|m| m.id.clone())
            .collect();
        let last = self.screen.messages().last().and_then(at_of);
        self.at_ms = last.or(self.at_ms);
        for id in all {
            let calls = self.message(&id).map(|m| m.tool_calls.clone());
            self.print(&id, look, drawn);
            for call in calls.unwrap_or_default() {
                self.begin(&call.id);
            }
        }
    }

    /// The state is another one: what the model has read now stands where it was read. What a
    /// rewind took back before that never does.
    fn let_go(&mut self, look: Look, drawn: &mut Drawn) {
        let before = std::mem::take(&mut self.state.held);
        self.read_state();
        let undone = self.screen.undone();
        let counts = |message: Option<&Message>| message.is_some_and(|m| !undone.hold(m));
        let is_read = |id: &String| !self.state.held.contains(id) && counts(self.message(id));
        let read: Vec<String> = before.into_iter().filter(is_read).collect();
        self.calls.retain(|id, _| counts(self.screen.caller(id)));
        let mut late = Drawn::default();
        for id in read {
            self.print(&id, look, &mut late);
        }
        drawn.lines.extend(late.lines);
    }

    /// A call has begun.
    fn begin(&mut self, id: &str) {
        let call = self.screen.caller(id).and_then(|one| call_in(one, id));
        let Some(call) = call else {
            return;
        };
        if self.printed.contains(&result_of(id)) {
            return;
        }
        let running = running(call, self.opened(), self.at_ms);
        self.calls.insert(id.to_owned(), running);
    }

    /// Print the message, once; an answer to it is another thing to print.
    fn print(&mut self, id: &str, look: Look, drawn: &mut Drawn) {
        let Some(message) = self.screen.message(id).cloned() else {
            return;
        };
        let is_new = self.printed.insert(id.to_owned());
        if is_new {
            drawn.lines.extend(self.lines(&message, look));
        }
        let is_answered =
            message.field("answer").is_some() && self.printed.insert(format!("{id}/answer"));
        if is_answered {
            drawn.lines.extend(lines::answered(look, &message));
        }
        if is_new || is_answered {
            drawn.messages.push(id.to_owned());
        }
    }

    fn lines(&mut self, message: &Message, look: Look) -> Vec<String> {
        match message.role {
            Role::Assistant => reply(message, look),
            Role::Tool => {
                let call = message.tool_call_id.clone().unwrap_or_default();
                self.printed.insert(result_of(&call));
                let known = self.calls.remove(&call);
                lines::ran(look, known.as_ref(), message)
            }
            Role::Activity => lines::activity(look, message),
            Role::Reasoning => Vec::new(),
            _ if !is_owner(message) => lines::said_by_another(look, message),
            _ if self.state.held.contains(&message.id) => {
                // It is printed where the model reads it.
                self.printed.remove(&message.id);
                Vec::new()
            }
            _ => lines::said(look, &message.words()),
        }
    }
}

/// The call of that id in `message`, unless it was taken back while it came.
fn call_in<'a>(message: &'a Message, id: &str) -> Option<&'a ToolCall> {
    let mut calls = message.tool_calls.iter();
    calls.find(|call| call.id == id && !is_void(call.metadata.as_ref()))
}

fn running(call: &ToolCall, opened: Option<&Opened>, since_ms: Option<u64>) -> Running {
    let input: Value = serde_json::from_str(&call.function.arguments).unwrap_or_default();
    let folder = opened.map_or_else(PathBuf::new, |opened| opened.cwd.clone());
    Running {
        name: call.function.name.clone(),
        about: summary(&input, &folder),
        since_ms: since_ms.unwrap_or_default(),
    }
}

/// What the result of a call is noted as.
fn result_of(call: &str) -> String {
    format!("{call}/result")
}

fn at_of(message: &Message) -> Option<u64> {
    lines::mark(message, "at_ms")
}

fn reply(message: &Message, look: Look) -> Vec<String> {
    let Some(words) = reply_in(message) else {
        return Vec::new();
    };
    let mut out = vec![String::new()];
    out.extend(markdown::render(&words, look));
    if lines::mark(message, "stop") == Some(Stop::Cut) {
        out.extend(lines::note(look, look.mark("■", "x"), "cut off here", DIM));
    }
    out
}
