//! The small model at work on a question. Its conversation is its own: nothing of it is in the
//! session's log, and its calls pass the same gate as the session's.

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use serde_json::json;

use super::{ABOUT, Cx, Done, Look, Tool as _, operations, ops};
use crate::model::tiers::Tier;
use crate::native::compact::tokens;
use crate::native::drive::{Drive, Request, Wish};
use crate::native::model::{NoReply, Reply, UNREADABLE};
use crate::native::opinion::Past;
use crate::native::turn::text_of;
use crate::native::window::Window;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Call, Event, Stop, calls};
use crate::session::ids::ItemId;

/// How often it may look before it has to answer.
const REPLIES: usize = 24;
/// The tokens of one reply of it, its thoughts among them.
const REPLY: u64 = 8000;
/// From this many tokens on it has to answer. Small models cost several times as much past
/// 100,000, and one more round of looking has to fit below that.
const FULL: u64 = 70_000;
/// What one round of its looking may bring, in bytes.
const ROUND: usize = 96 * 1024;
/// When it has to answer.
const SOON: Duration = Duration::from_secs(150);

const ENOUGH: &str =
    "You have looked enough. Answer now, with the JSON alone, from what you have seen.";
const TOO_MUCH: &str = "[The rest is left out: that was too much at once. Ask for fewer lines.]";
const ONLY_JSON: &str = "That was not the JSON that your instructions ask for. Send it alone, whole, and without a word around it.";

/// What a small model is to find out, and how.
pub struct Question {
    pub words: String,
    /// How it goes about it, and the JSON that it answers with.
    pub system: &'static str,
    pub tier: Tier,
    /// What the ledger says that it is for.
    pub why: &'static str,
}

/// Have a model look around until it answers `question` with something that `read` can read.
pub async fn looked_for<T>(
    question: Question,
    read: fn(&str) -> Option<T>,
    cx: &Cx,
) -> Result<T, String> {
    let mut search = Search::begun(question, cx).await?;
    loop {
        if let Some(found) = search.step(read).await? {
            return Ok(found);
        }
    }
}

struct Search {
    question: Question,
    /// The session's, but what it reads counts as seen by nobody, and is not left out because the
    /// session has it already.
    cx: Cx,
    drive: Drive,
    window: Window,
    began: Instant,
    rounds: usize,
    /// It has answered with something else, and was told so.
    is_warned: bool,
}

impl Search {
    /// A conversation that begins with that `question`.
    async fn begun(question: Question, cx: &Cx) -> Result<Self, String> {
        let asker = cx.gate.asker().ok_or("no model can be reached from here")?;
        let prefix = {
            let system = question.system;
            cx.blocking(move |cx| prefix(system, cx)).await
        };
        let first = Body::Said {
            id: ItemId::fresh(),
            by: Author::Owner {
                at: question.why.to_owned(),
            },
            content: vec![Block::text(&question.words)],
        };
        let mut search = Self {
            question,
            drive: Drive::new(asker.clone()),
            window: Window::new(cx.piles.clone()),
            cx: Cx {
                files: Arc::default(),
                past: Arc::new(Past::silent()),
                ..cx.clone()
            },
            began: Instant::now(),
            rounds: 0,
            is_warned: false,
        };
        let begun = prefix.and_then(|prefix| {
            search.take(prefix)?;
            search.take(first)
        });
        begun.map_err(said)?;
        Ok(search)
    }

    /// One reply of it: the answer, when it gives one, and otherwise what it wanted to see.
    async fn step<T>(&mut self, read: fn(&str) -> Option<T>) -> Result<Option<T>, String> {
        self.rounds += 1;
        let say = self.say();
        let reply = self.ask(say).await?;
        let called: Vec<Call> = calls(&reply.parts).cloned().collect();
        if say.is_none() && !called.is_empty() {
            let looked = self.look(called).await;
            return looked.map(|()| None).map_err(said);
        }
        let words = text_of(&reply.parts).unwrap_or_default();
        let found = read(&words);
        let had_a_chance = std::mem::replace(&mut self.is_warned, true);
        if found.is_none() && had_a_chance {
            return Err("what came back was no answer".to_owned());
        }
        Ok(found)
    }

    /// What it is told with the next request, when it may look no further.
    fn say(&self) -> Option<&'static str> {
        let is_over = self.rounds > REPLIES
            || tokens(self.window.weight()) > FULL
            || self.began.elapsed() > SOON;
        if self.is_warned {
            Some(ONLY_JSON)
        } else {
            is_over.then_some(ENOUGH)
        }
    }

    fn take(&mut self, body: Body) -> io::Result<()> {
        self.window.take(&Event {
            seq: self.window.seq() + 1,
            at_ms: 0,
            ms: None,
            body,
        })
    }

    async fn ask(&mut self, say: Option<&str>) -> Result<Reply, String> {
        let wish = Wish {
            tier: self.question.tier.to_string(),
            effort: None,
        };
        let on_disk = self.cx.journal.settled().await.map_err(said)?;
        let size = tokens(self.window.weight());
        let request = Request {
            say,
            why: Some(self.question.why),
            ..Request::new(&wish, size, REPLY, on_disk)
        };
        let cancel = &self.cx.cancel;
        let came = (self.drive).unseen(&mut self.window, &request, cancel);
        let reply = came.await.and_then(answer).map_err(why_none)?;
        let replied = Body::Replied {
            id: request.item,
            upto: self.window.seq(),
            parts: reply.parts.clone(),
            stop: reply.stop.clone(),
            request: None,
            kept: reply.kept.clone(),
            used: None,
        };
        self.take(replied).map_err(said)?;
        Ok(reply)
    }

    /// Do its calls, all at once: it has none that changes anything.
    async fn look(&mut self, called: Vec<Call>) -> io::Result<()> {
        let done = join_all(called.iter().map(|call| one(call, &self.cx))).await;
        let mut room = ROUND;
        for (call, done) in called.into_iter().zip(done) {
            self.take(Body::Ran {
                call: call.id,
                how: done.how,
                shown: within(done.shown, &mut room),
                full: None,
                touched: vec![],
            })?;
        }
        Ok(())
    }
}

/// Its instructions, and `look` as it has it: it cannot ask in its turn.
fn prefix(system: &str, cx: &Cx) -> io::Result<Body> {
    let mut input = Look.input();
    let fields = input.pointer_mut("/properties/ops/items/properties");
    if let Some(fields) = fields.and_then(|fields| fields.as_object_mut()) {
        fields.remove("ask");
    }
    let system = json!([{ "type": "text", "text": system.trim_end() }]);
    let tools = json!([{ "name": Look.name(), "description": ABOUT, "input_schema": input }]);
    Ok(Body::Window {
        system: cx.piles.keep(system.to_string().as_bytes())?,
        tools: cx.piles.keep(tools.to_string().as_bytes())?,
        carried: None,
        upto: 0,
    })
}

/// A reply that can be gone on from.
fn answer(reply: Reply) -> Result<Reply, NoReply> {
    match reply.stop {
        Stop::TooLong => Err(NoReply::TooLong),
        _ => Ok(reply),
    }
}

fn said(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn why_none(why: NoReply) -> String {
    match why {
        NoReply::Cancelled(_) => "it was stopped".to_owned(),
        NoReply::TooLong => "it read more than fits its window".to_owned(),
        NoReply::Program(plan) => format!("{plan} could not be used"),
        NoReply::Failed(fault) => fault.what,
    }
}

/// One call of the small model, judged like the session's own.
async fn one(call: &Call, cx: &Cx) -> Done {
    if call.name != Look.name() || call.input.get(UNREADABLE).is_some() {
        return Done::failed("There is `look` alone, with `ops` as its definition says.");
    }
    let mut ops = operations(&call.input);
    ops.retain(|op| ops::question(op).is_none());
    if ops.is_empty() {
        return Done::failed("Give `read`, `find` or `list`.");
    }
    let input = json!({ "ops": ops });
    cx.gate.perform(&Look, None, &input, cx).await
}

/// The blocks for which there is room.
fn within(mut kept: Vec<Block>, room: &mut usize) -> Vec<Block> {
    let had = kept.len();
    kept.retain(|block| {
        let size = block.say().len();
        let fits = size <= *room;
        *room -= if fits { size } else { 0 };
        fits
    });
    if kept.len() < had {
        kept.push(Block::text(TOO_MUCH));
    }
    kept
}
