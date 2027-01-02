//! What a program sends that leads a session by the standard: the conversation as it holds it, and the
//! answers to what the last run asked.

use serde::Deserialize;
use serde_json::Value;

use super::event::{Message, Role};
use crate::session::ask::{Ask, Stops, Want, deny};
use crate::session::ids::AskId;
use crate::session::order::What;

/// The standard's `RunAgentInput`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub thread_id: String,
    pub run_id: String,
    pub messages: Vec<Message>,
    /// What the program would run itself if the agent called it.
    #[serde(default)]
    pub tools: Vec<Value>,
    #[serde(default)]
    pub context: Vec<Context>,
    #[serde(default)]
    pub resume: Vec<Resume>,
    /// The session's state as the program holds it, with what it wants otherwise.
    #[serde(default)]
    pub state: Value,
    /// What the program wants handed on, in a form of its own.
    #[serde(default)]
    pub forwarded_props: Value,
}

/// Something for the agent to know.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Context {
    pub description: String,
    pub value: String,
}

/// What becomes of one question.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
    pub interrupt_id: String,
    pub status: Status,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Resolved,
    /// Nobody will answer it.
    Cancelled,
}

impl Input {
    /// The person's messages at the end that the session has not heard, in their order. What stands
    /// before an answer is of another conversation, or was heard.
    pub fn news(&self, is_known: impl Fn(&str) -> bool) -> Vec<&Message> {
        let said = self.messages.iter().rev();
        let said = said.filter(|message| message.role != Role::Activity);
        let is_new = |message: &&Message| message.role == Role::User && !is_known(&message.id);
        let mut news: Vec<&Message> = said.take_while(is_new).collect();
        news.reverse();
        news
    }
}

/// What the program wants the agent to know, in words.
#[must_use]
pub fn background(context: &[Context]) -> Option<String> {
    let one = |context: &Context| format!("{}: {}", context.description, context.value);
    let all: Vec<String> = context.iter().map(one).collect();
    (!all.is_empty()).then(|| all.join("\n\n"))
}

impl Resume {
    /// The order that this is, where `ask` is the question if it is still open. `None`: the question
    /// stays, since the work goes on without an answer.
    #[must_use]
    pub fn order(&self, ask: Option<&Ask>) -> Option<What> {
        let answer = |value| What::Answer {
            ask: AskId(self.interrupt_id.clone()),
            value,
        };
        match (self.status, ask) {
            (Status::Resolved, _) => Some(answer(self.payload.clone())),
            (Status::Cancelled, Some(ask)) => match (&ask.want, &ask.stops) {
                (Want::Permit { .. } | Want::Run(_), _) => Some(answer(deny(""))),
                (_, Stops::All) => Some(What::Stop),
                _ => None,
            },
            (Status::Cancelled, None) => None,
        }
    }
}
