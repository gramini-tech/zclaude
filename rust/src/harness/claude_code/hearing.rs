//! What the program says, line by line, and what each line changes.

use serde_json::Value;

use super::{BEHIND, SOON, Team, text};
use crate::harness::{Delta, DeltaOf};
use crate::session::ids::AskId;
use crate::session::log::LogError;

impl Team {
    pub(super) async fn heard(&mut self, line: &str) -> Result<(), LogError> {
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            tracing::debug!("a line that is no JSON");
            return Ok(());
        };
        self.hears_of_helpers(&line)?;
        // A subagent's words are in a record of its own.
        let is_ours = line.get("parent_tool_use_id").is_none_or(Value::is_null);
        match text(&line, "type") {
            "stream_event" if is_ours && self.words(&line) => self.catch_up(BEHIND).await,
            "assistant" if is_ours => {
                self.said(&line);
                Ok(())
            }
            "user" if is_ours => {
                self.said(&line);
                self.catch_up(BEHIND).await
            }
            "control_request" => {
                let is_speaking = self.speaking.is_some();
                self.catch_up(if is_speaking { SOON } else { BEHIND })
                    .await?;
                self.asked(&line)
            }
            "control_cancel_request" => self.withdrawn(text(&line, "request_id")),
            "control_response" => self.was_set(&line),
            "system" => {
                self.jobs(&line);
                Ok(())
            }
            "result" => {
                self.catch_up(BEHIND).await?;
                self.has_said_all(&line)?;
                self.ended(&line)
            }
            _ => Ok(()),
        }
    }

    /// It waits no more for an answer to its request.
    fn withdrawn(&mut self, request: &str) -> Result<(), LogError> {
        let asks = self.asks.iter();
        let gone = asks.filter(|(_, pending)| pending.request_id == request);
        let gone: Vec<AskId> = gone.map(|(id, _)| id.clone()).collect();
        gone.iter().try_for_each(|id| self.void(id))
    }

    /// It said a line, which its record has before that or after.
    fn said(&mut self, line: &Value) {
        let uuid = text(line, "uuid");
        self.said_last = (!self.read.remove(uuid)).then(|| uuid.to_owned());
    }

    /// Whether a reply is whole now.
    fn words(&mut self, line: &Value) -> bool {
        let event = line.get("event").unwrap_or(&Value::Null);
        match text(event, "type") {
            "message_start" => {
                self.speaking = event
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .map(Into::into);
            }
            "content_block_delta" => {
                let delta = event.get("delta").unwrap_or(&Value::Null);
                let of = match text(delta, "type") {
                    "text_delta" => DeltaOf::Text(text(delta, "text").to_owned()),
                    "thinking_delta" => DeltaOf::Thinking(text(delta, "thinking").to_owned()),
                    _ => return false,
                };
                if let Some(item) = self.speaking.clone() {
                    self.live.send(Delta { item, of });
                }
            }
            "message_stop" => {
                self.speaking = None;
                return true;
            }
            _ => {}
        }
        false
    }

    fn jobs(&mut self, line: &Value) {
        let task = text(line, "task_id");
        match text(line, "subtype") {
            "task_started"
                if line.get("is_backgrounded").and_then(Value::as_bool) == Some(true) =>
            {
                self.background.insert(task.to_owned());
            }
            "task_notification" => {
                self.background.remove(task);
            }
            _ => {}
        }
    }
}
