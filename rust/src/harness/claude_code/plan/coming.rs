//! A reply of a plan's program while it comes. It may take several messages: one that reached its
//! limit is gone on with, and one that a safeguard flagged is answered by another model.

use serde_json::{Value, json};
use tokio::time::Instant;

use super::{PlanProgram, failed, plain_name, refusal, text};
use crate::native::cancel::Cancel;
use crate::native::model::{Broken, NoReply, Reader, Reply, Step, words_only};
use crate::session::event::{Part, Stop};
use crate::session::ids::ItemId;
use crate::session::live::{Delta, DeltaOf, Live};

/// What the program calls it when another model goes on.
const SWITCHED: &str = "model_refusal_fallback";

pub(super) struct Coming<'a> {
    item: &'a ItemId,
    live: &'a Live,
    /// The messages that are there whole.
    whole: Vec<Reply>,
    reader: Reader,
    /// The model that another one took over from.
    instead_of: Option<String>,
    /// When something last came of it.
    pub alive: Instant,
}

impl PlanProgram {
    /// Its next line.
    pub(super) async fn hear(
        &mut self,
        until: Instant,
        cancel: &Cancel,
    ) -> Result<String, NoReply> {
        let heard = tokio::select! {
            heard = tokio::time::timeout_at(until, self.program.heard.recv()) => heard,
            () = cancel.cancelled() => {
                self.interrupt();
                return Err(NoReply::Cancelled(vec![]));
            }
        };
        let heard = heard.map_err(|_| failed("Claude Code said nothing for five minutes."))?;
        heard.ok_or_else(|| {
            let words = self.program.last_words();
            failed(&format!("Claude Code ended. {words}"))
        })
    }

    /// It is to stop what it does; it ends once it is dropped.
    pub(super) fn interrupt(&self) {
        self.program.say(&json!({
            "type": "control_request",
            "request_id": "stop",
            "request": { "subtype": "interrupt" },
        }));
    }

    /// What a line of its means for the reply that is coming; how that ended, if it did.
    pub(super) fn read(
        &mut self,
        mut told: Value,
        coming: &mut Coming,
    ) -> Option<Result<Reply, NoReply>> {
        if self.hands_over(&told) {
            coming.alive = Instant::now();
            return None;
        }
        let is_ours = told.get("parent_tool_use_id").is_none_or(Value::is_null);
        match text(&told, "type") {
            "control_request" => self.asks(&told),
            "assistant" if is_ours => self.at = Some(text(&told, "uuid").to_owned()),
            "stream_event" if is_ours => {
                let mut event = told.get_mut("event").map(Value::take).unwrap_or_default();
                plain_name(&mut event);
                self.has_spoken |= text(&event, "type") == "message_start";
                return coming.take(&event).transpose();
            }
            "system" if text(&told, "subtype") == SWITCHED => coming.switched(&told),
            "result" => return coming.ended(&told),
            _ => {}
        }
        None
    }
}

impl<'a> Coming<'a> {
    pub fn new(item: &'a ItemId, live: &'a Live) -> Self {
        Self {
            item,
            live,
            whole: Vec::new(),
            reader: Reader::default(),
            instead_of: None,
            alive: Instant::now(),
        }
    }

    fn tell(&self, of: DeltaOf) {
        self.live.send(Delta {
            item: self.item.clone(),
            of,
        });
    }

    /// The words that had come when the person stopped it.
    pub fn so_far(self) -> Vec<Part> {
        let whole = self.whole.into_iter().reduce(after);
        let mut parts = words_only(whole.map(|reply| reply.parts).unwrap_or_default());
        parts.extend(self.reader.so_far());
        parts
    }

    /// Another model answers, and what was shown of this one's reply is void.
    fn switched(&mut self, told: &Value) {
        let from = text(told, "original_model").to_owned();
        self.tell(DeltaOf::Again(format!(
            "the safeguards of {from} flagged it"
        )));
        self.instead_of = Some(from);
    }

    /// An event of its stream; the reply, where it calls something.
    fn take(&mut self, event: &Value) -> Result<Option<Reply>, NoReply> {
        let void = self.anew(event);
        let step = self.reader.take(event);
        let news = self.news(step)?;
        void.into_iter().chain(news).for_each(|of| self.tell(of));
        Ok(self.end(|reply| reply.stop == Stop::Calls))
    }

    /// A message that begins while another one is open replaces that.
    fn anew(&mut self, event: &Value) -> Option<DeltaOf> {
        let begins = event.get("type").and_then(Value::as_str) == Some("message_start");
        let before = begins.then(|| std::mem::take(&mut self.reader));
        let is_void = before.is_some_and(|reader| reader.has_begun());
        is_void.then(|| DeltaOf::Again("the reply broke off".to_owned()))
    }

    /// What there is to show of a step.
    fn news(&mut self, step: Result<Step, Broken>) -> Result<Option<DeltaOf>, NoReply> {
        let shown = match step {
            Ok(Step::Nothing) => return Ok(None),
            Ok(Step::Content(of)) => of,
            Ok(Step::End(reply)) => {
                self.whole.push(reply);
                std::mem::take(&mut self.reader);
                None
            }
            // It asks again by itself.
            Err(Broken::Cut(why) | Broken::Away(why)) => {
                std::mem::take(&mut self.reader);
                Some(DeltaOf::Again(why))
            }
            Err(Broken::Full(fault)) => return Err(NoReply::Failed(fault)),
            Err(Broken::For(why)) => return Err(why),
        };
        self.alive = Instant::now();
        Ok(shown)
    }

    /// The program's turn is over; `None` while it has something left to do.
    fn ended(&mut self, told: &Value) -> Option<Result<Reply, NoReply>> {
        if told.get("queued_turn_count").and_then(Value::as_u64) > Some(0) {
            return None;
        }
        let is_error = told.get("is_error").and_then(Value::as_bool) == Some(true);
        let reply = self.end(|reply| !is_error || reply.stop == Stop::Refused);
        Some(reply.ok_or_else(|| refusal(told)))
    }

    /// All that came as one reply, if the last message of it `is_last`.
    fn end(&mut self, is_last: impl Fn(&Reply) -> bool) -> Option<Reply> {
        self.whole.last().filter(|reply| is_last(reply))?;
        let mut reply = self.whole.drain(..).reduce(after)?;
        reply.served.instead_of = self.instead_of.take();
        Some(reply)
    }
}

/// Two messages as one reply. Nothing of one that was refused counts.
fn after(before: Reply, reply: Reply) -> Reply {
    if before.stop == Stop::Refused {
        return reply;
    }
    // A call that was cut there was not made.
    let mut parts = before.parts;
    parts.retain(|part| !matches!(part, Part::Call(_)));
    parts.extend(reply.parts);
    Reply { parts, ..reply }
}
