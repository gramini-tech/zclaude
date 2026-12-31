//! The messages of a stream, each put together from its events.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::agui::event::{Content, Event, Kind, Message, Object, Role};
use crate::agui::patch::{self, Operation};

mod calls;
mod marks;

use marks::Marks;

#[derive(Debug, Default)]
pub(super) struct Talk {
    messages: Vec<Message>,
    at: BTreeMap<String, usize>,
    /// The message that holds each call.
    calls: BTreeMap<String, String>,
}

impl Talk {
    pub(super) fn of(messages: Vec<Message>) -> Self {
        let at = messages.iter().map(|m| m.id.clone()).zip(0..).collect();
        let calls = messages.iter().flat_map(|message| {
            let calls = message.tool_calls.iter();
            calls.map(|call| (call.id.clone(), message.id.clone()))
        });
        let calls = calls.collect();
        Self {
            messages,
            at,
            calls,
        }
    }

    pub(super) fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub(super) fn message(&self, id: &str) -> Option<&Message> {
        self.messages.get(*self.at.get(id)?)
    }

    pub(super) fn caller(&self, call: &str) -> Option<&Message> {
        self.message(self.calls.get(call)?)
    }

    /// Do `edit` to the message of that name, made where there is none.
    fn change(&mut self, id: &str, role: Role, edit: impl FnOnce(&mut Message)) {
        if !self.at.contains_key(id) {
            self.at.insert(id.to_owned(), self.messages.len());
            self.messages.push(Message {
                id: id.to_owned(),
                role,
                ..Default::default()
            });
        }
        let message = self.at.get(id).and_then(|at| self.messages.get_mut(*at));
        if let Some(message) = message {
            edit(message);
        }
    }

    pub(super) fn take(&mut self, event: Event) -> Result<(), String> {
        let more = Marks {
            metadata: event.metadata,
            by: event.subagent_run_id,
        };
        match event.is {
            Kind::TextMessageStart {
                message_id,
                role,
                name,
            } => self.change(&message_id, role, |message| {
                message.name = name.or_else(|| message.name.take());
                message.begin();
                more.on(message);
            }),
            Kind::ReasoningMessageStart { message_id, role } => {
                self.change(&message_id, role, |message| {
                    message.begin();
                    more.on(message);
                });
            }
            Kind::TextMessageContent { message_id, delta }
            | Kind::ReasoningMessageContent { message_id, delta } => {
                self.change(&message_id, Role::Assistant, |message| {
                    message.say(&delta);
                    more.on(message);
                });
            }
            Kind::TextMessageEnd { message_id } | Kind::ReasoningMessageEnd { message_id } => {
                self.change(&message_id, Role::Assistant, |message| more.on(message));
            }
            Kind::ToolCallResult {
                message_id,
                tool_call_id,
                content,
            } => self.change(&message_id, Role::Tool, |message| {
                message.tool_call_id = Some(tool_call_id);
                message.content = Some(content);
                more.on(message);
            }),
            is @ (Kind::ActivitySnapshot { .. } | Kind::ActivityDelta { .. }) => {
                return self.activity(is, more);
            }
            is => self.call(is, more.metadata),
        }
        Ok(())
    }

    fn activity(&mut self, is: Kind, more: Marks) -> Result<(), String> {
        let (id, activity_type, content) = match is {
            Kind::ActivitySnapshot {
                message_id,
                replace,
                ..
            } if replace == Some(false) && self.at.contains_key(&message_id) => return Ok(()),
            Kind::ActivitySnapshot {
                message_id,
                activity_type,
                content,
                ..
            } => (message_id, activity_type, content),
            Kind::ActivityDelta {
                message_id,
                activity_type,
                patch,
            } => {
                let content = self.patched(&message_id, &patch)?;
                (message_id, activity_type, content)
            }
            _ => return Ok(()),
        };
        self.change(&id, Role::Activity, |message| {
            message.activity_type = Some(activity_type);
            message.content = Some(Content::Object(content));
            more.on(message);
        });
        Ok(())
    }

    fn patched(&self, id: &str, patch: &[Operation]) -> Result<Object, String> {
        let was = match self.message(id).and_then(|message| message.content.clone()) {
            Some(Content::Object(was)) => Value::Object(was),
            _ => json!({}),
        };
        let Value::Object(now) = patch::applied(&was, patch)? else {
            return Err("an activity is an object".to_owned());
        };
        Ok(now)
    }
}
