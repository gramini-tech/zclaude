//! The calls in the messages, each put together from its events.

use super::Talk;
use super::marks::merge;
use crate::agui::event::{CallType, Function, Kind, Object, Role, ToolCall};

impl Talk {
    pub(super) fn call(&mut self, is: Kind, metadata: Option<Object>) {
        let (id, delta) = match is {
            Kind::ToolCallStart {
                tool_call_id: id,
                tool_call_name: name,
                parent_message_id: parent,
            } => {
                if !self.calls.contains_key(&id) {
                    let parent = parent.unwrap_or_else(|| id.clone());
                    let call = begun(&id, name);
                    self.change(&parent, Role::Assistant, |m| m.tool_calls.push(call));
                    self.calls.insert(id.clone(), parent);
                }
                (id, String::new())
            }
            Kind::ToolCallArgs {
                tool_call_id,
                delta,
            } => (tool_call_id, delta),
            Kind::ToolCallEnd { tool_call_id } => (tool_call_id, String::new()),
            // It changes no message.
            _ => return,
        };
        let Some(parent) = self.calls.get(&id).cloned() else {
            return;
        };
        self.change(&parent, Role::Assistant, |message| {
            if let Some(call) = message.tool_calls.iter_mut().find(|call| call.id == id) {
                call.function.arguments.push_str(&delta);
                merge(&mut call.metadata, metadata);
            }
        });
    }

    /// The start of a call that others already hold a part of.
    pub(in crate::agui::screen) fn call_again(&self, id: &str) -> Option<Kind> {
        let parent = self.calls.get(id)?;
        let mut calls = self.message(parent)?.tool_calls.iter();
        let call = calls.find(|call| call.id == id)?;
        Some(Kind::ToolCallStart {
            tool_call_id: id.to_owned(),
            tool_call_name: call.function.name.clone(),
            parent_message_id: Some(parent.clone()),
        })
    }
}

fn begun(id: &str, name: String) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        is: CallType::Function,
        function: Function {
            name,
            arguments: String::new(),
        },
        metadata: None,
    }
}
