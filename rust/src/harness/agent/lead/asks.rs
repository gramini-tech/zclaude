//! What the agent says and asks while the lead listens. A turn's updates go into the log; a
//! request of its own (a call's permission, a file) goes to the gate in a thread of its own and
//! is answered by what comes back, so that a stop is still heard meanwhile.

use serde_json::{Value, json};

use super::Lead;
use crate::harness::agent::client::{Heard, METHOD_NOT_FOUND, NOT_FOUND};
use crate::harness::agent::permit::{self, Held, Ruled};
use crate::harness::agent::updates;
use crate::native::tools::Done;
use crate::session::block::say_all;
use crate::session::event::{Body, RunEnd};
use crate::session::ids::CallId;
use crate::session::log::LogError;

/// The most of an unknown update that is kept in the log.
const KEPT: usize = 2000;

impl Lead {
    pub(super) fn heard(&mut self, heard: Heard) -> Result<(), LogError> {
        match heard {
            Heard::Gone(error) => self.ended(Err(error)),
            Heard::Note(message) => self.update(&message),
            Heard::Ask { id, method, params } => {
                self.asked(id, &method, &params);
                Ok(())
            }
        }
    }

    /// A notification. What belongs to the turn in flight is its turn's; the rest is told of.
    fn update(&mut self, message: &Value) -> Result<(), LogError> {
        let Some(update) = message.pointer("/params/update") else {
            return Ok(());
        };
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if matches!(
            kind,
            "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update"
        ) {
            let Some(turn) = &mut self.turn else {
                // Said outside any turn (a replay, or as a session opens): nothing to hold it.
                return Ok(());
            };
            let cwd = self.journal.opened().cwd.clone();
            return turn.update(
                &self.journal,
                &self.live,
                self.journal.piles(),
                &cwd,
                update,
            );
        }
        if let Some(plan) = updates::plan(update) {
            return self.journal.append(plan).map(|_| ());
        }
        self.fact(kind, update)
    }

    /// Something told of: usage, a notice, or a kind this version does not know (kept whole,
    /// so that nothing the agent says is lost).
    fn fact(&mut self, kind: &str, update: &Value) -> Result<(), LogError> {
        let mut value = update.clone();
        if let Some(object) = value.as_object_mut() {
            object.remove("sessionUpdate");
        }
        let (key, text) = match kind {
            "usage_update" => ("usage", usage(&value)),
            "notice" => ("notice", notice(&value)),
            // What the session was told of as it opened, or nothing of ours: a replay, a list of
            // the agent's commands, a person's words echoed back.
            "current_mode_update"
            | "config_option_update"
            | "session_info_update"
            | "user_message_chunk"
            | "available_commands_update" => return Ok(()),
            _ => ("agent.update", cut(&value.to_string())),
        };
        self.journal
            .append(Body::Told {
                key: key.to_owned(),
                value: json!({ "kind": kind, "of": value }),
                text,
                quoted: None,
            })
            .map(|_| ())
    }

    /// The agent asks for something. One is judged at a time; the rest wait their turn.
    fn asked(&mut self, id: Value, method: &str, params: &Value) {
        if self.permit.is_some() {
            self.waiting
                .push_back((id, method.to_owned(), params.clone()));
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        let cwd = self.journal.opened().cwd.clone();
        let known = params
            .pointer("/toolCall/toolCallId")
            .and_then(Value::as_str)
            .and_then(|call| self.turn.as_ref().and_then(|turn| turn.seen(call)));
        let asked = permit::Ask::of(method, params, known.as_ref(), &cwd);
        // Nothing else is served here: there is no terminal, and no tool of ours.
        let Ok(asked) = asked else {
            let _ = client.refuse(
                &id,
                METHOD_NOT_FOUND,
                "cdeck does not serve that request: it has no terminal, and its tools are its own.",
            );
            return;
        };
        let held = Held {
            id,
            call: asked.call,
            options: asked.options,
        };
        let cx = self.cx.clone();
        let job = tokio::task::spawn_blocking(move || asked.ask.judge(&cx));
        self.permit = Some((held, job));
    }

    /// The gate has answered: the agent is answered, and the next of its requests is judged.
    pub(super) fn ruled(&mut self, ruled: Result<Ruled, Done>) -> Result<(), LogError> {
        let Some((held, _)) = self.permit.take() else {
            return Ok(());
        };
        if let Some(client) = &mut self.client {
            // It was busy with something of ours: that counts as being heard.
            client.touch();
        }
        self.answer(&held, ruled)?;
        if let Some((id, method, params)) = self.waiting.pop_front() {
            self.asked(id, &method, &params);
        }
        Ok(())
    }

    /// Answer the agent's request as the gate ruled.
    fn answer(&mut self, held: &Held, ruled: Result<Ruled, Done>) -> Result<(), LogError> {
        let Some(client) = &self.client else {
            return Ok(());
        };
        let id = &held.id;
        match ruled {
            Ok(Ruled::Permit { .. }) => {
                let outcome = permit::allowed(&held.options)
                    .unwrap_or_else(|| permit::refused(&held.options));
                let _ = client.reply(id, &outcome);
            }
            Ok(Ruled::Read { content }) => {
                let _ = client.reply(id, &json!({ "content": content }));
            }
            Ok(Ruled::Written) => {
                let _ = client.reply(id, &json!({}));
            }
            Ok(Ruled::Missing { what }) => {
                let _ = client.refuse(id, NOT_FOUND, &what);
            }
            Err(done) => match &held.call {
                Some(call) => {
                    let _ = client.reply(id, &permit::refused(&held.options));
                    self.denied(call, done)?;
                }
                None => {
                    let _ = client.refuse(id, permit::INTERNAL, &say_all(&done.shown));
                }
            },
        }
        Ok(())
    }

    /// The gate refused a call (or nobody answered, or the session was stopped): the agent is
    /// told it may not, and the log says why.
    fn denied(&mut self, call: &CallId, done: Done) -> Result<(), LogError> {
        let why = match done.how {
            RunEnd::Denied(why) => why,
            RunEnd::Stopped => "the session was stopped".to_owned(),
            _ => say_all(&done.shown),
        };
        let Some(turn) = &mut self.turn else {
            return Ok(());
        };
        let seen = turn
            .seen(call.as_str())
            .unwrap_or_else(|| json!({ "toolCallId": call.as_str() }));
        turn.refused(&self.journal, &seen, &why)
    }
}

fn usage(update: &Value) -> String {
    use std::fmt::Write as _;
    let used = update.get("used").map_or("?".to_owned(), Value::to_string);
    let size = update.get("size").map_or("?".to_owned(), Value::to_string);
    let mut text = format!("It has used {used} of {size}.");
    if let Some(cost) = update.pointer("/cost")
        && let (Some(amount), Some(unit)) = (
            cost.get("amount").map(Value::to_string),
            cost.get("currency").and_then(Value::as_str),
        )
    {
        let _ = write!(text, " It cost {amount} {unit}.");
    }
    text
}

fn notice(update: &Value) -> String {
    let title = update.get("title").and_then(Value::as_str).unwrap_or("");
    let said = update
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let how = update
        .get("severity")
        .and_then(Value::as_str)
        .unwrap_or("notice");
    format!("[{how}] {title}: {said}")
}

fn cut(text: &str) -> String {
    let cut: String = text.chars().take(KEPT).collect();
    if cut.len() < text.len() {
        format!("{cut} ..")
    } else {
        cut
    }
}
