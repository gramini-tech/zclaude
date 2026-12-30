//! The rules of what a message is made of: thoughts, steps and calls.

use super::names::Is;
use super::{Kept, Rules, need};
use crate::agui::event::{Kind, Role};

impl Rules {
    pub(super) fn of_part(&mut self, is: &Kind) -> Kept {
        match is {
            Kind::ReasoningStart { message_id } => self.names.opens(Is::Span, message_id),
            Kind::ReasoningEnd { message_id } => self.names.closes(Is::Span, message_id),
            Kind::ReasoningMessageStart { message_id, .. } => {
                self.names.opens(Is::Reasoning, message_id)
            }
            Kind::ReasoningMessageContent { message_id, .. } => {
                self.names.goes_on(Is::Reasoning, message_id)
            }
            Kind::ReasoningMessageEnd { message_id } => {
                self.names.closes(Is::Reasoning, message_id)
            }
            Kind::StepStarted { step_name } => self.names.opens(Is::Step, step_name),
            Kind::StepFinished { step_name } => self.names.closes(Is::Step, step_name),
            _ => self.of_call(is),
        }
    }

    fn of_call(&mut self, is: &Kind) -> Kept {
        match is {
            Kind::ToolCallStart {
                tool_call_id,
                parent_message_id,
                ..
            } => {
                if let Some(parent) = parent_message_id {
                    self.names.names(Is::Text(Role::Assistant), parent)?;
                }
                self.unanswered.insert(tool_call_id.clone());
                self.names.begins(Is::Call, tool_call_id)
            }
            Kind::ToolCallArgs { tool_call_id, .. } => self.names.goes_on(Is::Call, tool_call_id),
            Kind::ToolCallEnd { tool_call_id } => self.names.closes(Is::Call, tool_call_id),
            Kind::ToolCallResult {
                message_id,
                tool_call_id,
                ..
            } => {
                need(self.names.is(message_id).is_none(), || {
                    format!("there is a message {message_id} already")
                })?;
                self.unanswered.remove(tool_call_id);
                self.names.names(Is::Result, message_id)
            }
            _ => Ok(()),
        }
    }
}
