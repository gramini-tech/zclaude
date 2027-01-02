//! One request of a turn, and what its reply is worth.

use std::time::Instant;

use super::{Loop, Mind, millis};
use crate::native::cancel::Cancel;
use crate::native::drive::Request;
use crate::native::model::{NoReply, Reply, Served};
use crate::session::event::{Body, Counted, Fault, Kept, Part, Stop, TurnEnd};
use crate::session::ids::{ItemId, RequestId};
use crate::session::log::LogError;

/// What was asked, for the line that says what came of it.
struct Asked {
    item: ItemId,
    id: RequestId,
    /// The last event that was in it.
    upto: u64,
    ms: u64,
}

impl Asked {
    fn replied(self, parts: Vec<Part>, stop: Stop, by: By) -> Body {
        let By { kept, used } = by;
        Body::Replied {
            id: self.item,
            upto: self.upto,
            parts,
            stop,
            // A program asks by itself, once or more often, and names no request.
            request: kept.is_none().then_some(self.id),
            kept,
            used,
        }
    }
}

/// Who gave a reply, as far as the log keeps it.
struct By {
    kept: Option<Kept>,
    used: Option<Box<Counted>>,
}

impl By {
    fn of(served: &Served, kept: Option<Kept>) -> Self {
        let counted = |tokens| Counted {
            model: served.model.clone(),
            tokens,
        };
        let used = served.used.map(counted).map(Box::new);
        Self { kept, used }
    }
}

/// What is said when another model goes on.
fn switched(served: &Served) -> Option<String> {
    let from = served.instead_of.as_ref()?;
    Some(format!(
        "The safeguards of {from} flagged this conversation, as they sometimes do with ordinary work. {} goes on in its place.",
        served.model
    ))
}

fn no_program(plan: &str) -> TurnEnd {
    TurnEnd::Failed(Fault::new(format!("{plan} could not be used.")))
}

impl Loop {
    /// Ask the model, with room for `limit` tokens, and go by what it says.
    pub(super) async fn ask(
        &mut self,
        size: u64,
        limit: u64,
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<Option<TurnEnd>, LogError> {
        let upto = self.window.seq();
        let wish = self.wish();
        let request = Request::new(&wish, size, limit, self.journal.settled().await?);
        let began = Instant::now();
        let came = (self.drive)
            .ask(&mut self.window, &request, &self.live, cancel)
            .await;
        let asked = Asked {
            item: request.item,
            id: request.id,
            upto,
            ms: millis(began),
        };
        match came {
            Ok(reply) => self.heard(reply, asked, mind, cancel).await,
            Err(NoReply::Cancelled(parts)) => self.cut_off(parts, asked),
            Err(NoReply::TooLong) => self.too_long(cancel, mind).await,
            Err(NoReply::Program(plan)) => Ok(Some(no_program(&plan))),
            Err(NoReply::Failed(fault)) => Ok(Some(TurnEnd::Failed(fault))),
        }
    }

    /// The person stopped it: what it had said by then is kept.
    fn cut_off(&self, parts: Vec<Part>, asked: Asked) -> Result<Option<TurnEnd>, LogError> {
        if !parts.is_empty() {
            let ms = asked.ms;
            let replied = asked.replied(
                parts,
                Stop::Cut,
                By {
                    kept: None,
                    used: None,
                },
            );
            self.journal.append_timed(replied, Some(ms))?;
        }
        Ok(Some(TurnEnd::Stopped))
    }

    async fn heard(
        &mut self,
        reply: Reply,
        asked: Asked,
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<Option<TurnEnd>, LogError> {
        let switched = switched(&reply.served);
        let by = By::of(&reply.served, reply.kept);
        self.served = Some(reply.served);
        let (parts, stop, ms) = (reply.parts, reply.stop, asked.ms);
        if matches!(stop, Stop::Empty | Stop::Written) {
            return self.no_reply(&stop, mind);
        }
        if stop == Stop::TooLong {
            return self.too_long(cancel, mind).await;
        }
        (mind.was_none, mind.has_rolled) = (false, false);
        mind.replies += 1;
        let replied = asked.replied(parts.clone(), stop.clone(), by);
        self.journal.append_timed(replied, Some(ms))?;
        if let Some(said) = switched {
            self.tell("notice", &said)?;
        }
        self.after(&parts, &stop, mind, cancel).await
    }

    /// A reply that is none is not kept, and is asked for once more: only reasoning cannot be sent
    /// back, and calls written as text would teach the model to write the next ones so too.
    fn no_reply(&mut self, stop: &Stop, mind: &mut Mind) -> Result<Option<TurnEnd>, LogError> {
        let is_written = *stop == Stop::Written;
        if std::mem::replace(&mut mind.was_none, true) {
            let why = if is_written {
                "The model wrote its tool calls as text, twice: nothing of them ran."
            } else {
                "The model answered twice with nothing."
            };
            let next = "Say it in other words, or choose another model.";
            return Ok(Some(TurnEnd::Failed(Fault::new(why).with_next(next))));
        }
        if is_written {
            self.tell(
                "written",
                "Your last reply wrote its tool calls out as text, so none of them ran, and it was left out here. Make them again as real tool calls.",
            )?;
        }
        Ok(None)
    }
}
